//! The open file. All changes go through [`Pdf::set`], which records what was
//! there before; that journal gives undo, redo and cheap live previews.

use crate::pdfium::{Engine, StdWidths};
use crate::shrink::{self, Candidate, Quality, Smaller};
use crate::sysfont::SystemFonts;
use anyhow::{Context, Result, bail};
use lopdf::encryption::crypt_filters::{Aes256CryptFilter, CryptFilter};
use lopdf::xref::XrefEntry;
use lopdf::{
    Dictionary, Document, EncryptionState, EncryptionVersion, LoadOptions, Object, ObjectId, Permissions, Stream,
    StringFormat, dictionary,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

/// Upper bound for a single decompressed stream (guards against zip bombs).
const MAX_STREAM: usize = 512 << 20;

/// The smallest step between the tiles of a pattern that is drawn, in parts of
/// the size of a tile.
const MIN_TILE_STEP: f64 = 0.05;

/// Lookups that follow references and treat `null` as absent.
pub trait Resolve {
    fn deref<'a>(&'a self, o: &'a Object) -> &'a Object;
    fn look<'a>(&'a self, d: &'a Dictionary, key: &[u8]) -> Option<&'a Object>;
    fn dict<'a>(&'a self, o: &'a Object) -> Option<&'a Dictionary>;
    /// The numbers of a list, such as the sides of an area. `None` if there are more or fewer.
    fn numbers<const N: usize>(&self, d: &Dictionary, key: &[u8]) -> Option<[f64; N]>;
    /// What the content of a page means by a name.
    fn resource<'a>(&'a self, resources: &'a Dictionary, category: &[u8], name: &[u8]) -> Option<&'a Object>;
    fn stream_data(&self, o: &Object) -> Option<Vec<u8>>;
    /// How a stream with this dictionary is packed, for [`unpacked`].
    fn filters(&self, d: &Dictionary) -> Dictionary;
    /// A filter or its parameters with everything in place.
    fn without_references(&self, o: &Object) -> Object;
    fn flat(&self, o: &Object) -> Object;
}

impl Resolve for Document {
    fn deref<'a>(&'a self, o: &'a Object) -> &'a Object {
        self.dereference(o).map(|(_, o)| o).unwrap_or(&Object::Null)
    }

    fn look<'a>(&'a self, d: &'a Dictionary, key: &[u8]) -> Option<&'a Object> {
        d.get(key).ok().map(|o| self.deref(o)).filter(|o| !matches!(o, Object::Null))
    }

    fn dict<'a>(&'a self, o: &'a Object) -> Option<&'a Dictionary> {
        match self.deref(o) {
            Object::Dictionary(d) => Some(d),
            Object::Stream(s) => Some(&s.dict),
            _ => None,
        }
    }

    fn numbers<const N: usize>(&self, d: &Dictionary, key: &[u8]) -> Option<[f64; N]> {
        let Object::Array(all) = self.look(d, key)? else { return None };
        let all: Vec<f64> = all.iter().filter_map(|o| num_of(Some(self.deref(o)))).collect();
        all.try_into().ok()
    }

    fn resource<'a>(&'a self, resources: &'a Dictionary, category: &[u8], name: &[u8]) -> Option<&'a Object> {
        let all = self.look(resources, category).and_then(|o| self.dict(o))?;
        self.look(all, name)
    }

    /// `None` if it is no stream or cannot be unpacked.
    fn stream_data(&self, o: &Object) -> Option<Vec<u8>> {
        let Object::Stream(s) = self.deref(o) else { return None };
        unpacked(self.filters(&s.dict), &s.content)
    }

    fn filters(&self, d: &Dictionary) -> Dictionary {
        // The unpacker does not follow references.
        let mut out = Dictionary::new();
        for key in [&b"Filter"[..], b"DecodeParms"] {
            if let Some(o) = self.look(d, key) {
                out.set(key, self.without_references(o));
            }
        }
        out
    }

    fn without_references(&self, o: &Object) -> Object {
        match self.deref(o) {
            Object::Array(a) => a.iter().map(|o| self.deref(o)).map(|o| self.flat(o)).collect::<Vec<_>>().into(),
            o => self.flat(o),
        }
    }

    fn flat(&self, o: &Object) -> Object {
        match o {
            Object::Dictionary(d) => {
                Object::Dictionary(d.iter().map(|(k, v)| (k.clone(), self.deref(v).clone())).collect())
            }
            o => o.clone(),
        }
    }
}

/// The data of a stream, without the document it is in. `None` if it cannot be unpacked.
pub fn unpacked(filters: Dictionary, content: &[u8]) -> Option<Vec<u8>> {
    let is_packed = match filters.get(b"Filter") {
        Ok(Object::Array(all)) => !all.is_empty(),
        found => found.is_ok(),
    };
    if !is_packed {
        return Some(content.to_vec());
    }
    let data = Stream::new(filters, content.to_vec()).decompressed_content_with_limit(MAX_STREAM).ok()?;
    // Damaged data comes back as nothing at all, without an error.
    let lost = data.is_empty() && content.len() > 32;
    (!lost).then_some(data)
}

pub fn num_of(o: Option<&Object>) -> Option<f64> {
    match o? {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(r) => Some(*r),
        _ => None,
    }
}

pub fn name_of(o: Option<&Object>) -> Option<String> {
    match o? {
        Object::Name(n) => Some(String::from_utf8_lossy(n).into_owned()),
        _ => None,
    }
}

/// Crop box and rotation of a page, in PDF points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageBox {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
    /// Clockwise, one of 0, 90, 180, 270.
    pub rotate: i64,
}

/// How large a new page is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PageSize {
    /// Like the page before it, and turned the same way.
    Same,
    /// Width and height in PDF points.
    Points(f64, f64),
}

impl PageSize {
    /// The sizes that paper usually has.
    pub const PAPER: [(&'static str, Self); 7] = [
        ("A3", Self::Points(841.89, 1190.55)),
        ("A4", Self::Points(595.28, 841.89)),
        ("A4 (landscape)", Self::Points(841.89, 595.28)),
        ("A5", Self::Points(419.53, 595.28)),
        ("Letter", Self::Points(612.0, 792.0)),
        ("Letter (landscape)", Self::Points(792.0, 612.0)),
        ("Legal", Self::Points(612.0, 1008.0)),
    ];
}

/// What a page consists of.
pub struct PageContent {
    pub data: Vec<u8>,
    /// False if a part is damaged and missing here.
    pub complete: bool,
}

impl PageBox {
    /// Size as displayed.
    pub fn size(&self) -> (f64, f64) {
        let (w, h) = (self.x1 - self.x0, self.y1 - self.y0);
        if self.rotate % 180 == 0 { (w, h) } else { (h, w) }
    }

    /// Page space → display space (origin top left, y down, unscaled).
    pub fn to_view(&self) -> crate::geom::Affine {
        use crate::geom::Affine as A;
        let (w, h) = (self.x1 - self.x0, self.y1 - self.y0);
        let m = match self.rotate {
            90 => A::new(0.0, 1.0, 1.0, 0.0, 0.0, 0.0),
            180 => A::new(-1.0, 0.0, 0.0, 1.0, w, 0.0),
            270 => A::new(0.0, -1.0, -1.0, 0.0, h, w),
            _ => A::new(1.0, 0.0, 0.0, -1.0, 0.0, h),
        };
        A::translate(-self.x0, -self.y0).then(&m)
    }
}

#[derive(Default)]
pub struct Change {
    pub label: String,
    /// What was changed, in a few words.
    pub about: String,
    /// Index of the page at that time, if it was a change to a single page.
    pub page: Option<usize>,
    /// When it was finished.
    pub time: Option<std::time::SystemTime>,
    objects: HashMap<ObjectId, Option<Object>>,
    pages: Option<Vec<ObjectId>>,
    touched: HashSet<ObjectId>,
}

impl Change {
    /// The page whose content was changed, if it was just one.
    pub fn touched_page(&self) -> Option<ObjectId> {
        self.touched.iter().next().copied().filter(|_| self.touched.len() == 1 && self.pages.is_none())
    }
}

pub struct Pdf {
    pub doc: Document,
    pages: Vec<ObjectId>,
    /// Every page and page-tree node ever seen, including deleted ones.
    page_nodes: HashSet<ObjectId>,
    versions: HashMap<ObjectId, u64>,
    pending: Change,
    pending_max_id: u32,
    undo: Vec<(u64, Change)>,
    redo: Vec<(u64, Change)>,
    next_revision: u64,
    /// The state before the oldest change that can still be undone.
    base_revision: u64,
    saved_revision: u64,
    pub fonts: SystemFonts,
    embedded: HashMap<fontdb::ID, [ObjectId; 6]>,
    /// The file limits what may be done with it; saving drops that.
    pub was_restricted: bool,
    /// Needed to open the file once it is saved.
    password: Option<String>,
    /// The same for the file that is on disk now.
    saved_password: Option<String>,
    /// How much smaller the pictures are in the saved file, and those that are known.
    quality: Quality,
    smaller: Smaller,
    /// Of the file that was saved last, in bytes, and how much that is less than with the
    /// original pictures.
    saved_size: (usize, usize),
}

/// An object that is on its way to another place, with everything it refers to.
pub(crate) struct Parcel {
    doc: Document,
    id: ObjectId,
}

const INHERITED: [&[u8]; 4] = [b"Resources", b"MediaBox", b"CropBox", b"Rotate"];
/// Our own entry in pages that were made for text from the page before.
const CONTINUES: &[u8] = b"PdfEditor_Continues";
/// How many changes can be undone. After that, the oldest ones are only kept in the document.
pub const MAX_UNDO: usize = 200;
/// In place of the saved revision. No change ever gets this number.
const NEVER_SAVED: u64 = u64::MAX;

impl Pdf {
    pub fn open(bytes: &[u8], engine: &Engine) -> Result<Pdf> {
        Self::open_protected(bytes, None, engine)
    }

    /// Without the right password for a protected file, the error is
    /// [`PasswordNeeded`](crate::pdfium::PasswordNeeded).
    pub fn open_protected(bytes: &[u8], password: Option<&str>, engine: &Engine) -> Result<Pdf> {
        let mut pdf = Self::read(bytes, password, engine)?;
        // Saving must not take away the protection unasked.
        pdf.password = password.map(str::to_owned);
        pdf.saved_password.clone_from(&pdf.password);
        Ok(pdf)
    }

    fn read(bytes: &[u8], password: Option<&str>, engine: &Engine) -> Result<Pdf> {
        let copy = || (bytes.to_vec(), password.map(str::to_owned));
        let (owned, key) = copy();
        // PDFium goes first: it reports passwords reliably, and its page count
        // reveals whether the strict parser below missed anything.
        let expected = match engine.run(move |p| p.page_count(&owned, key.as_deref())) {
            Ok(n) => n,
            // Badly damaged files: whatever our own parser finds is a bonus.
            Err(e) => {
                return match Self::parse(bytes, password) {
                    Ok(pdf) if !pdf.pages.is_empty() && !pdf.was_restricted => Ok(pdf),
                    _ => Err(e),
                };
            }
        };
        let strict = Self::parse(bytes, password).ok().filter(|pdf| pdf.pages.len() == expected && expected > 0);
        let strict = match strict {
            Some(pdf) if !pdf.has_unread_parts() => return Ok(pdf),
            damaged => damaged,
        };
        let repair = || {
            let (owned, key) = copy();
            let mut pdf = Self::parse(&engine.run(move |p| p.repair(&owned, key.as_deref()))?, None)?;
            pdf.was_restricted = password.is_none() && bytes.windows(8).any(|w| w == b"/Encrypt");
            if pdf.pages.is_empty() {
                bail!("the file contains no pages");
            }
            Ok(pdf)
        };
        match (repair(), strict) {
            // Better a file with a gap than none, or one with fewer pages.
            (Ok(pdf), Some(strict)) if pdf.pages.len() != expected => Ok(strict),
            (Err(_), Some(strict)) => Ok(strict),
            (repaired, _) => repaired,
        }
    }

    /// Whether the pages need something that is in the file but could not be
    /// read. It would be missing on the screen, and for good once the file is saved.
    fn has_unread_parts(&self) -> bool {
        let is_in_file = |id: &ObjectId| {
            matches!(self.doc.reference_table.get(id.0), Some(XrefEntry::Normal { .. } | XrefEntry::Compressed { .. }))
        };
        // Without a usable length, the parser leaves the content out.
        let is_unread = |s: &Stream| {
            s.content.is_empty() && !matches!(self.doc.look(&s.dict, b"Length"), Some(Object::Integer(0)))
        };
        let mut seen: HashSet<ObjectId> = self.pages.iter().copied().collect();
        let mut rest: Vec<&Object> = self.pages.iter().filter_map(|p| self.doc.objects.get(p)).collect();
        while let Some(o) = rest.pop() {
            match o {
                Object::Reference(id) if seen.insert(*id) => match self.doc.objects.get(id) {
                    Some(o) => rest.push(o),
                    None if is_in_file(id) => return true,
                    None => {}
                },
                Object::Array(a) => rest.extend(a),
                Object::Dictionary(d) => rest.extend(d.iter().map(|(_, o)| o)),
                Object::Stream(s) if is_unread(s) => return true,
                Object::Stream(s) => rest.extend(s.dict.iter().map(|(_, o)| o)),
                _ => {}
            }
        }
        false
    }

    pub fn open_path(path: &Path, engine: &Engine) -> Result<Pdf> {
        Self::open_protected_path(path, None, engine)
    }

    pub fn open_protected_path(path: &Path, password: Option<&str>, engine: &Engine) -> Result<Pdf> {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let bytes = std::fs::read(path).with_context(|| format!("Could not read “{name}”"))?;
        Self::open_protected(&bytes, password, engine).with_context(|| format!("Could not open “{name}”"))
    }

    fn parse(bytes: &[u8], password: Option<&str>) -> Result<Pdf> {
        let options = LoadOptions { password: password.map(str::to_owned), ..LoadOptions::default() };
        let mut doc = Document::load_mem_with_options(bytes, options)?;
        let was_encrypted = doc.is_encrypted() || doc.encryption_state.is_some();
        if doc.is_encrypted() && doc.encryption_state.is_none() {
            doc.decrypt(password.unwrap_or_default())?;
        }
        // The parser does not find the method if it is stored in another place, and
        // then takes the encrypted data for the content.
        let is_unknown = |s: &EncryptionState| {
            let method = s.default_stream_filter();
            s.version() >= 4 && !method.is_empty() && method != b"Identity" && !s.crypt_filters().contains_key(method)
        };
        if doc.encryption_state.as_ref().is_some_and(is_unknown) {
            bail!("the encryption of the file is not known");
        }
        // Encryption without a password is only there for restrictions.
        let allows_all = |s: &EncryptionState| s.permissions().contains(Permissions::all());
        let was_restricted =
            was_encrypted && (password.is_none() || !doc.encryption_state.as_ref().is_some_and(allows_all));
        doc.trailer.remove(b"Encrypt");
        doc.encryption_state = None;
        doc.max_id = doc.objects.keys().map(|k| k.0).max().unwrap_or(0).max(doc.max_id);
        Self::from_document(doc, was_restricted)
    }

    /// A new document with one empty page of this size, in points.
    pub fn blank(width: f64, height: f64) -> Result<Pdf> {
        let page = dictionary! {
            "Type" => "Page", "Resources" => Dictionary::new(),
            "MediaBox" => [0.0, 0.0, width, height].map(Object::from).to_vec(),
        };
        let id = (1, 0);
        let catalog = dictionary! { "Type" => "Catalog" };
        Self::from_document(assemble(vec![(id, page.into())], &[id], catalog, None, id.0, "1.7"), false)
    }

    fn from_document(doc: Document, was_restricted: bool) -> Result<Pdf> {
        let mut pdf = Pdf {
            pending_max_id: doc.max_id,
            doc,
            pages: vec![],
            page_nodes: HashSet::new(),
            versions: HashMap::new(),
            pending: Change::default(),
            undo: vec![],
            redo: vec![],
            next_revision: 1,
            base_revision: 0,
            saved_revision: 0,
            fonts: SystemFonts::default(),
            embedded: HashMap::new(),
            was_restricted,
            password: None,
            saved_password: None,
            quality: Quality::Original,
            smaller: Smaller::new(),
            saved_size: (0, 0),
        };
        pdf.flatten_page_tree()?;
        pdf.pending_max_id = pdf.doc.max_id;
        Ok(pdf)
    }

    /// Turn the page tree into a plain list and copy inherited attributes into
    /// each page, so pages can be moved around freely.
    fn flatten_page_tree(&mut self) -> Result<()> {
        let root = self.doc.catalog()?.get(b"Pages")?.as_reference()?;
        let mut stack = vec![(root, Dictionary::new())];
        while let Some((id, mut inherited)) = stack.pop() {
            let Some(node) = self.doc.objects.get(&id).and_then(|o| o.as_dict().ok()).cloned() else {
                continue;
            };
            let first_visit = self.page_nodes.insert(id);
            for key in INHERITED {
                if let Ok(v) = node.get(key) {
                    inherited.set(key, v.clone());
                }
            }
            if let Some(Object::Array(kids)) = self.doc.look(&node, b"Kids") {
                if first_visit {
                    let kids: Vec<_> = kids.iter().filter_map(|k| k.as_reference().ok()).collect();
                    stack.extend(kids.into_iter().rev().map(|k| (k, inherited.clone())));
                }
            } else {
                let mut page = node;
                page.set("Type", "Page");
                for (k, v) in &inherited {
                    page.set(k.clone(), v.clone());
                }
                // A page listed twice must become two pages.
                let id = if first_visit { id } else { self.doc.new_object_id() };
                self.page_nodes.insert(id);
                self.doc.objects.insert(id, page.into());
                self.pages.push(id);
            }
        }
        Ok(())
    }

    // ---- reading ---------------------------------------------------------

    pub fn pages(&self) -> &[ObjectId] {
        &self.pages
    }

    pub fn page_dict(&self, id: ObjectId) -> &Dictionary {
        static EMPTY: std::sync::LazyLock<Dictionary> = std::sync::LazyLock::new(Dictionary::new);
        self.doc.objects.get(&id).and_then(|o| o.as_dict().ok()).unwrap_or(&EMPTY)
    }

    /// Changes whenever the page needs to be drawn again.
    pub fn version(&self, page: ObjectId) -> u64 {
        self.versions.get(&page).copied().unwrap_or(0)
    }

    pub fn page_box(&self, id: ObjectId) -> PageBox {
        let page = self.page_dict(id);
        let rect = |key: &[u8]| -> Option<[f64; 4]> {
            let [a, b, c, d] = self.doc.numbers(page, key)?;
            let r = [a.min(c), b.min(d), a.max(c), b.max(d)];
            (r[2] - r[0] > 0.0 && r[3] - r[1] > 0.0).then_some(r)
        };
        let media = rect(b"MediaBox").unwrap_or([0.0, 0.0, 612.0, 792.0]);
        let crop = rect(b"CropBox")
            .map(|c| {
                [c[0].max(media[0]), c[1].max(media[1]), c[2].min(media[2]), c[3].min(media[3])]
            })
            .filter(|c| c[2] > c[0] && c[3] > c[1])
            .unwrap_or(media);
        let rotate = num_of(self.doc.look(page, b"Rotate")).unwrap_or(0.0) as i64;
        PageBox {
            x0: crop[0],
            y0: crop[1],
            x1: crop[2],
            y1: crop[3],
            rotate: (rotate / 90 * 90).rem_euclid(360),
        }
    }

    /// Content streams of a page, joined the way viewers read them.
    pub fn page_content(&self, id: ObjectId) -> PageContent {
        let (mut data, mut complete) = (vec![], true);
        let mut add = |o: &Object| {
            if let Some(d) = self.doc.stream_data(o) {
                data.extend_from_slice(&d);
                data.push(b'\n');
            } else if matches!(self.doc.deref(o), Object::Stream(_)) {
                complete = false;
            }
        };
        match self.doc.look(self.page_dict(id), b"Contents") {
            Some(Object::Array(a)) => a.iter().for_each(add),
            Some(o) => add(o),
            None => {}
        }
        PageContent { data, complete }
    }

    // ---- journal ---------------------------------------------------------

    pub fn set(&mut self, id: ObjectId, obj: impl Into<Object>) {
        let old = self.doc.objects.insert(id, obj.into());
        self.pending.objects.entry(id).or_insert(old);
    }

    pub fn add(&mut self, obj: impl Into<Object>) -> ObjectId {
        let id = self.doc.new_object_id();
        self.set(id, obj);
        id
    }

    pub fn touch(&mut self, page: ObjectId) {
        *self.versions.entry(page).or_default() += 1;
        self.pending.touched.insert(page);
    }

    fn set_pages(&mut self, pages: Vec<ObjectId>) {
        let old = std::mem::replace(&mut self.pages, pages);
        self.pending.pages.get_or_insert(old);
    }

    /// Swap the document state with the one stored in `change`.
    fn swap(&mut self, change: &mut Change) {
        for (id, slot) in &mut change.objects {
            let now = match slot.take() {
                Some(o) => self.doc.objects.insert(*id, o),
                None => self.doc.objects.remove(id),
            };
            *slot = now;
        }
        if let Some(p) = &mut change.pages {
            std::mem::swap(p, &mut self.pages);
        }
        for page in &change.touched {
            *self.versions.entry(*page).or_default() += 1;
        }
    }

    /// Drop everything since the last commit (used for live previews).
    pub fn rollback(&mut self) {
        let mut change = std::mem::take(&mut self.pending);
        self.swap(&mut change);
        self.doc.max_id = self.pending_max_id;
        // These numbers are free again. What gets them next, such as a font, would
        // be taken for a page and left out.
        self.page_nodes.retain(|id| id.0 <= self.pending_max_id);
    }

    /// Finish an edit as one undo step. Returns false if nothing changed.
    pub fn commit(&mut self, label: &str) -> bool {
        self.commit_about(label, String::new())
    }

    /// Like `commit`, with a description for the list of changes.
    pub fn commit_about(&mut self, label: &str, about: String) -> bool {
        if self.pending.objects.is_empty() && self.pending.pages.is_none() {
            self.pending = Change::default();
            return false;
        }
        let mut change = std::mem::take(&mut self.pending);
        change.label = label.into();
        change.about = about;
        change.time = Some(std::time::SystemTime::now());
        change.page = change.touched_page().and_then(|p| self.pages.iter().position(|q| *q == p));
        self.undo.push((self.next_revision, change));
        self.next_revision += 1;
        self.pending_max_id = self.doc.max_id;
        self.redo.clear();
        if self.undo.len() > MAX_UNDO {
            self.base_revision = self.undo.remove(0).0;
        }
        true
    }

    pub fn undo(&mut self) -> Option<String> {
        self.rollback();
        let (rev, mut change) = self.undo.pop()?;
        self.swap(&mut change);
        let label = change.label.clone();
        self.redo.push((rev, change));
        Some(label)
    }

    pub fn redo(&mut self) -> Option<String> {
        self.rollback();
        let (rev, mut change) = self.redo.pop()?;
        self.swap(&mut change);
        let label = change.label.clone();
        self.undo.push((rev, change));
        Some(label)
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|(_, c)| &c.label[..])
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|(_, c)| &c.label[..])
    }

    fn revision(&self) -> u64 {
        self.undo.last().map_or(self.base_revision, |(r, _)| *r)
    }

    /// All changes, oldest first, including those that are undone at the moment.
    pub fn history(&self) -> impl Iterator<Item = &Change> {
        self.undo.iter().chain(self.redo.iter().rev()).map(|(_, c)| c)
    }

    /// How many changes of the history are in effect.
    pub fn history_position(&self) -> usize {
        self.undo.len()
    }

    /// The position of the history that is on disk, if it is still reachable.
    pub fn saved_position(&self) -> Option<usize> {
        let changes = self.undo.iter().chain(self.redo.iter().rev()).map(|(r, _)| *r);
        std::iter::once(self.base_revision).chain(changes).position(|r| r == self.saved_revision)
    }

    /// Whether the oldest changes have been dropped.
    pub fn history_is_cut(&self) -> bool {
        self.base_revision != 0
    }

    pub fn is_dirty(&self) -> bool {
        self.revision() != self.saved_revision || self.password != self.saved_password
    }

    pub fn mark_saved(&mut self) {
        self.saved_revision = self.revision();
        self.saved_password.clone_from(&self.password);
    }

    // ---- password --------------------------------------------------------

    pub fn has_password(&self) -> bool {
        self.password.is_some()
    }

    /// Protect the file with a password from the next time it is saved, or no
    /// longer. This is no change of the document, so it cannot be undone. Returns
    /// the old password.
    pub fn set_password(&mut self, password: Option<String>) -> Option<String> {
        std::mem::replace(&mut self.password, password)
    }

    // ---- pages -----------------------------------------------------------

    /// Also removes what the rest of the file says about these pages, such as
    /// what was filled in there.
    pub fn delete_pages(&mut self, ids: &HashSet<ObjectId>) -> Result<()> {
        let left: Vec<_> = self.pages.iter().copied().filter(|p| !ids.contains(p)).collect();
        if left.is_empty() {
            bail!("A PDF needs at least one page.");
        }
        self.set_pages(left);
        crate::edit::forget_pages(self, ids);
        Ok(())
    }

    /// Move pages so that they end up in front of the page now at `at`.
    pub fn move_pages(&mut self, ids: &HashSet<ObjectId>, at: usize) {
        let at = at.min(self.pages.len());
        let pick = |s: &[ObjectId], want: bool| -> Vec<ObjectId> {
            s.iter().copied().filter(|p| ids.contains(p) == want).collect()
        };
        let (head, tail) = self.pages.split_at(at);
        let new = [pick(head, false), pick(&self.pages, true), pick(tail, false)].concat();
        if new != self.pages {
            self.set_pages(new);
        }
    }

    /// Turn pages clockwise by a multiple of 90 degrees.
    pub fn rotate_pages(&mut self, ids: &HashSet<ObjectId>, degrees: i64) {
        for id in ids {
            let mut page = self.page_dict(*id).clone();
            page.set("Rotate", (self.page_box(*id).rotate + degrees).rem_euclid(360));
            self.set(*id, page);
            self.touch(*id);
        }
    }

    /// Insert an empty page after another one.
    pub fn add_page(&mut self, after: ObjectId, size: PageSize) -> ObjectId {
        let mut page = dictionary! { "Type" => "Page", "Resources" => Dictionary::new() };
        match size {
            PageSize::Same => {
                for key in [&b"MediaBox"[..], b"CropBox", b"Rotate", b"UserUnit"] {
                    if let Ok(v) = self.page_dict(after).get(key) {
                        page.set(key, v.clone());
                    }
                }
            }
            PageSize::Points(width, height) => {
                page.set("MediaBox", [0.0, 0.0, width, height].map(Object::from).to_vec());
            }
        }
        let id = self.add(page);
        self.page_nodes.insert(id);
        self.touch(id);
        let mut pages = self.pages.clone();
        let at = pages.iter().position(|p| *p == after).map_or(pages.len(), |i| i + 1);
        pages.insert(at, id);
        self.set_pages(pages);
        id
    }

    /// The next page, if it was made for text that did not fit on this one, and
    /// the space there was between the two parts of the text.
    pub fn continuation(&self, page: ObjectId) -> Option<(ObjectId, f64)> {
        let at = self.pages.iter().position(|p| *p == page)?;
        let next = *self.pages.get(at + 1)?;
        let Object::Array(a) = self.doc.look(self.page_dict(next), CONTINUES)? else { return None };
        let [from, gap] = &a[..] else { return None };
        (from.as_reference().ok()? == page).then_some((next, num_of(Some(gap))?))
    }

    /// Remember that `page` takes the text that does not fit on `from`.
    pub fn set_continuation(&mut self, from: ObjectId, page: ObjectId, gap: f64) {
        let mut dict = self.page_dict(page).clone();
        dict.set(CONTINUES, vec![from.into(), Object::Real(gap)]);
        self.set(page, dict);
    }

    /// A document of its own with only these pages, as they are now.
    pub fn extract(&self, ids: &HashSet<ObjectId>) -> Result<Pdf> {
        let mut copy = Self::from_document(self.finished()?, false)?;
        let others: HashSet<ObjectId> = copy.pages.iter().copied().filter(|p| !ids.contains(p)).collect();
        copy.delete_pages(&others)?;
        // Once more, without what only the other pages needed.
        Self::from_document(copy.finished()?, false)
    }

    /// A new document with all pages of another one and what was filled in there. What else
    /// that one has stays behind, such as its title, bookmarks and attached files. It counts as
    /// changed until it is saved.
    pub fn with_pages_of(other: &Pdf) -> Result<Pdf> {
        let mut copy = Copier::new(&other.doc, &other.page_nodes);
        for page in &other.pages {
            copy.allow_page(*page);
        }
        let mut catalog = dictionary! { "Type" => "Catalog" };
        if let Some(layers) = other.layers() {
            catalog.set("OCProperties", copy.map_object(layers));
        }
        if let Some(Object::Dictionary(form)) = other.doc.look(other.doc.catalog()?, b"AcroForm") {
            let mut form = form.clone();
            // They describe the other file as a whole.
            form.remove(b"SigFlags");
            form.remove(b"XFA");
            catalog.set("AcroForm", copy.map_object(&form.into()));
        }
        copy.run();
        for (_, page) in copy.out.iter_mut().filter(|(id, _)| other.page_nodes.contains(id)) {
            if let Object::Dictionary(page) = page {
                // Refers to the structure tree, which stays behind, too.
                page.remove(b"StructParents");
            }
        }
        let doc = assemble(copy.out, &other.pages, catalog, None, other.doc.max_id, "1.7");
        let mut pdf = Self::from_document(doc, false)?;
        pdf.saved_revision = NEVER_SAVED;
        Ok(pdf)
    }

    /// Insert all pages of another document. Returns the new page ids.
    pub fn insert_document(&mut self, other: &Pdf, at: usize) -> Vec<ObjectId> {
        let mut copy = Copier::new(&other.doc, &other.page_nodes);
        copy.next_id = Some(self.doc.max_id + 1);
        let new_pages: Vec<_> = other.pages.iter().map(|p| copy.allow_page(*p)).collect();
        // Form fields live outside the page; bring them along so they stay fillable.
        let form = other.doc.catalog().ok().and_then(|c| other.doc.look(c, b"AcroForm")).cloned();
        let form = form.map(|f| copy.map_object(&f));
        copy.run();
        let (objects, next_id) = (copy.out, copy.next_id.unwrap());
        self.doc.max_id = next_id - 1;
        for (id, obj) in objects {
            self.set(id, obj);
        }
        for id in &new_pages {
            let mut page = self.page_dict(*id).clone();
            // Refers to the other document's structure tree.
            page.remove(b"StructParents");
            self.set(*id, page);
            self.page_nodes.insert(*id);
        }
        if let Some(Object::Dictionary(form)) = form {
            self.merge_form(form);
        }
        let mut pages = self.pages.clone();
        let at = at.min(pages.len());
        pages.splice(at..at, new_pages.iter().copied());
        self.set_pages(pages);
        new_pages
    }

    /// Only this page in a document of its own, as it is now. That is faster than
    /// with [`extract`](Self::extract), but it can still refer to things that belong
    /// to other pages. All objects keep their numbers.
    pub(crate) fn page_alone(&self, id: ObjectId) -> Result<Pdf> {
        let mut copy = Copier::new(&self.doc, &self.page_nodes);
        copy.allow_page(id);
        let mut catalog = dictionary! { "Type" => "Catalog" };
        if let Some(layers) = self.layers() {
            catalog.set("OCProperties", copy.map_object(layers));
        }
        copy.run();
        Self::from_document(assemble(copy.out, &[id], catalog, None, self.doc.max_id, "1.7"), false)
    }

    /// Copy an object with everything it refers to.
    pub(crate) fn take_out(&self, id: ObjectId) -> Parcel {
        let mut copy = Copier::new(&self.doc, &self.page_nodes);
        copy.enqueue(id);
        copy.run();
        let mut doc = Document::new();
        doc.objects.extend(copy.out);
        Parcel { doc, id }
    }

    /// Add what was taken out of this or another document. Returns its new number.
    pub(crate) fn put_in(&mut self, parcel: &Parcel) -> ObjectId {
        let pages = HashSet::new();
        let mut copy = Copier::new(&parcel.doc, &pages);
        copy.next_id = Some(self.doc.max_id + 1);
        let id = copy.enqueue(parcel.id);
        copy.run();
        let (objects, next_id) = (copy.out, copy.next_id.unwrap());
        self.doc.max_id = next_id - 1;
        for (id, obj) in objects {
            self.set(id, obj);
        }
        id
    }

    fn merge_form(&mut self, theirs: Dictionary) {
        let Ok(root) = self.doc.trailer.get(b"Root").and_then(|r| r.as_reference()) else { return };
        let Ok(mut catalog) = self.doc.catalog().cloned() else { return };
        let mut form = match self.doc.look(&catalog, b"AcroForm") {
            Some(Object::Dictionary(d)) => d.clone(),
            _ => Dictionary::new(),
        };
        // Those of deleted pages are empty.
        let is_there = |doc: &Document, o: &Object| !matches!(doc.deref(o), Object::Null);
        let fields = |doc: &Document, d: &Dictionary| match doc.look(d, b"Fields") {
            Some(Object::Array(a)) => a.iter().filter(|o| is_there(doc, o)).cloned().collect(),
            _ => vec![],
        };
        let all = [fields(&self.doc, &form), fields(&self.doc, &theirs)].concat();
        if all.is_empty() {
            return;
        }
        for (k, v) in &theirs {
            // Signature flags and XFA describe the other file as a whole.
            if !form.has(k) && k != b"SigFlags" && k != b"XFA" {
                form.set(k.clone(), v.clone());
            }
        }
        form.set("Fields", all);
        catalog.set("AcroForm", form);
        self.set(root, catalog);
    }

    // ---- embedding fonts -------------------------------------------------

    /// Write the current subset of a system font; returns its font object.
    pub fn embed_font(&mut self, id: fontdb::ID) -> Option<ObjectId> {
        let s = self.fonts.face(id)?.subset()?;
        let ids = match self.embedded.get(&id) {
            Some(ids) => *ids,
            None => {
                let ids = std::array::from_fn(|_| self.doc.new_object_id());
                // Reserve these numbers for good, even if this edit is rolled back.
                self.pending_max_id = self.doc.max_id;
                self.embedded.insert(id, ids);
                ids
            }
        };
        let [font, cid_font, descriptor, file, map, unicode] = ids;
        let deflate = |dict: Dictionary, data: Vec<u8>| {
            let mut st = Stream::new(dict, data);
            let _ = st.compress();
            st
        };
        self.set(
            font,
            dictionary! {
                "Type" => "Font", "Subtype" => "Type0", "BaseFont" => s.base_font.clone(),
                "Encoding" => "Identity-H", "DescendantFonts" => vec![cid_font.into()],
                "ToUnicode" => unicode,
            },
        );
        let widths: Vec<Object> =
            s.widths.iter().flat_map(|(c, w)| [(*c as i64).into(), Object::Array(vec![(*w).into()])]).collect();
        self.set(
            cid_font,
            dictionary! {
                "Type" => "Font", "Subtype" => "CIDFontType2", "BaseFont" => s.base_font.clone(),
                "CIDSystemInfo" => dictionary! {
                    "Registry" => Object::String(b"Adobe".to_vec(), StringFormat::Literal),
                    "Ordering" => Object::String(b"Identity".to_vec(), StringFormat::Literal),
                    "Supplement" => 0,
                },
                "FontDescriptor" => descriptor, "DW" => 1000, "W" => widths, "CIDToGIDMap" => map,
            },
        );
        self.set(
            descriptor,
            dictionary! {
                "Type" => "FontDescriptor", "FontName" => s.base_font, "Flags" => s.flags,
                "FontBBox" => s.bbox.map(Object::from).to_vec(), "ItalicAngle" => s.italic_angle,
                "Ascent" => s.ascent, "Descent" => s.descent, "CapHeight" => s.ascent * 0.8,
                "StemV" => 80, "FontFile2" => file,
            },
        );
        let len = s.file.len() as i64;
        self.set(file, deflate(dictionary! { "Length1" => len }, s.file));
        self.set(map, deflate(Dictionary::new(), s.cid_to_gid));
        self.set(unicode, deflate(Dictionary::new(), s.to_unicode));
        Some(font)
    }

    // ---- output ----------------------------------------------------------

    /// A one-page PDF for the renderer: small, whatever the document's size.
    pub fn single_page(&self, id: ObjectId) -> Vec<u8> {
        self.only_page(id, true)
    }

    /// The same without marks and notes. They are not a part of a scan.
    pub fn page_without_marks(&self, id: ObjectId) -> Vec<u8> {
        self.only_page(id, false)
    }

    /// The layers of the file, and which of them are shown.
    fn layers(&self) -> Option<&Object> {
        self.doc.catalog().ok()?.get(b"OCProperties").ok()
    }

    fn only_page(&self, id: ObjectId, with_marks: bool) -> Vec<u8> {
        let mut copy = Copier::new(&self.doc, &self.page_nodes);
        copy.for_display = true;
        copy.allow_page(id);
        let layers = self.layers().map(|o| copy.map_object(o));
        copy.run();
        for (_, page) in copy.out.iter_mut().filter(|(i, _)| *i == id && !with_marks) {
            if let Object::Dictionary(page) = page {
                page.remove(b"Annots");
            }
        }
        let max_id = copy.out.iter().map(|(i, _)| i.0).max().unwrap_or(0).max(id.0);
        let mut catalog = dictionary! { "Type" => "Catalog" };
        if let Some(l) = layers {
            catalog.set("OCProperties", l);
        }
        write(assemble(copy.out, &[id], catalog, None, max_id, "1.7"))
    }

    // ---- smaller pictures ------------------------------------------------

    /// How much smaller the pictures are in the file from the next time it is saved.
    /// The open document always keeps the originals. What is `known` is not packed again.
    pub fn set_quality(&mut self, quality: Quality, known: Smaller) {
        (self.quality, self.smaller) = (quality, known);
    }

    /// The size of the saved file, and what it would be with the original pictures, if
    /// some are smaller.
    pub fn packed_size(&self) -> Option<(usize, usize)> {
        let (size, gain) = self.saved_size;
        (gain > 0).then_some((size, size + gain))
    }

    /// Pack the pictures that were added since, or all if there was no time for it before.
    fn pack_pictures(&mut self, std: &StdWidths) {
        if self.quality == Quality::Original {
            return;
        }
        let is_known = |c: &Candidate| self.smaller.get(&c.id).is_some_and(|(length, _)| *length == c.length());
        let new: Vec<Candidate> = shrink::candidates(self, std).into_iter().filter(|c| !is_known(c)).collect();
        let quality = self.quality;
        let packed = shrink::on_all_cores(&new, |c| (c.id, (c.length(), c.smaller(quality))), || {});
        self.smaller.extend(packed);
    }

    /// Put the smaller pictures into a document that is to be saved. Returns how many
    /// bytes that saves.
    fn replace_pictures(&self, doc: &mut Document) -> usize {
        let mut gain = 0;
        for (id, (length, new)) in &self.smaller {
            if let Some(new) = new
                && let Some(Object::Stream(old)) = doc.objects.get_mut(id)
                && old.content.len() == *length
            {
                gain += length - new.content.len();
                *old = new.clone();
            }
        }
        gain
    }

    /// The finished document, never encrypted.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        Ok(write(self.finished()?))
    }

    /// The file to save: encrypted if it has a password.
    /// With how many bytes the smaller pictures save.
    fn to_file(&self) -> Result<(Vec<u8>, usize)> {
        let mut doc = self.finished()?;
        let gain = self.replace_pictures(&mut doc);
        if let Some(password) = &self.password {
            encrypt(&mut doc, password).context("The file could not be protected with this password")?;
            // Packed objects are encrypted all together, which lopdf cannot do.
            return Ok((write(doc), gain));
        }
        Ok((write_packed(doc), gain))
    }

    /// Contains only what is still in use, so deleted pages and replaced text
    /// are really gone.
    fn finished(&self) -> Result<Document> {
        let mut copy = Copier::new(&self.doc, &self.page_nodes);
        for p in &self.pages {
            copy.allow_page(*p);
        }
        let mut catalog = self.doc.catalog()?.clone();
        catalog.remove(b"Pages");
        let Object::Dictionary(catalog) = copy.map_object(&catalog.into()) else { unreachable!() };
        let info = self.doc.trailer.get(b"Info").ok().map(|i| copy.map_object(i));
        copy.run();
        // 2.0 files keep their version; older ones may now use 1.7 features.
        let version = if self.doc.version.as_str() > "1.7" { &self.doc.version[..] } else { "1.7" };
        Ok(assemble(copy.out, &self.pages, catalog, info, self.doc.max_id, version))
    }

    /// Save via a temporary file, so a crash or full disk cannot destroy the
    /// original. The result is checked with PDFium before it replaces anything.
    pub fn save(&mut self, path: &Path, engine: &Engine) -> Result<()> {
        use std::io::Write;
        self.pack_pictures(&engine.std_widths);
        let (bytes, gain) = self.to_file()?;
        let (check, key, expected) = (bytes.clone(), self.password.clone(), self.pages.len());
        let found = engine.run(move |p| p.page_count(&check, key.as_deref())).context("Saving was stopped")?;
        if found != expected {
            bail!("Saving was stopped: the new file would have {found} instead of {expected} pages");
        }
        // Follow links, so that the link itself is not replaced by a file.
        let target = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let mut name = std::ffi::OsString::from(".");
        name.push(target.file_name().context("No file name")?);
        name.push(format!(".{}.tmp", std::process::id()));
        let tmp = target.with_file_name(name);
        let result = (|| -> std::io::Result<()> {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            if let Ok(meta) = std::fs::metadata(&target) {
                std::fs::set_permissions(&tmp, meta.permissions())?;
            }
            std::fs::rename(&tmp, &target)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result.with_context(|| format!("Could not write “{}”", target.display()))?;
        self.saved_size = (bytes.len(), gain);
        self.mark_saved();
        Ok(())
    }
}

/// Encrypt with AES-256, as defined in PDF 2.0. Who has the password may do everything.
fn encrypt(doc: &mut Document, password: &str) -> Result<()> {
    const FILTER: &[u8] = b"StdCF";
    let random = |bytes: &mut [u8]| getrandom::fill(bytes).map_err(|e| anyhow::anyhow!("No random numbers: {e}"));
    let (mut key, mut id) = ([0_u8; 32], [0_u8; 16]);
    random(&mut key)?;
    random(&mut id)?;
    let filter: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter);
    let state = EncryptionState::try_from(EncryptionVersion::V5 {
        encrypt_metadata: true,
        crypt_filters: BTreeMap::from([(FILTER.to_vec(), filter)]),
        file_encryption_key: &key,
        stream_filter: FILTER.to_vec(),
        string_filter: FILTER.to_vec(),
        owner_password: password,
        user_password: password,
        permissions: Permissions::all(),
    })?;
    doc.encrypt(&state)?;
    // Encrypted files must have one.
    let id = Object::String(id.to_vec(), StringFormat::Hexadecimal);
    doc.trailer.set("ID", vec![id.clone(), id]);
    Ok(())
}

fn write(mut doc: Document) -> Vec<u8> {
    let mut bytes = vec![];
    doc.save_to(&mut bytes).expect("writing to memory cannot fail");
    bytes
}

/// The same, but as small as possible. Most files have thousands of small objects,
/// such as links and the structure for screen readers. They are packed in groups, or
/// a file that had them packed before could become several times as large.
fn write_packed(mut doc: Document) -> Vec<u8> {
    let mut bytes = vec![];
    doc.save_modern(&mut bytes).expect("writing to memory cannot fail");
    bytes
}

/// A complete document with a flat page tree.
fn assemble(
    objects: Vec<(ObjectId, Object)>,
    pages: &[ObjectId],
    mut catalog: Dictionary,
    info: Option<Object>,
    max_id: u32,
    version: &str,
) -> Document {
    let mut out = Document::with_version(version);
    out.objects.extend(objects);
    out.max_id = max_id;
    let tree = out.new_object_id();
    for p in pages {
        if let Some(Object::Dictionary(d)) = out.objects.get_mut(p) {
            d.set("Parent", tree);
        }
    }
    let kids: Vec<Object> = pages.iter().map(|p| (*p).into()).collect();
    out.objects.insert(
        tree,
        dictionary! { "Type" => "Pages", "Count" => kids.len() as i64, "Kids" => kids }.into(),
    );
    catalog.set("Pages", tree);
    let root = out.add_object(catalog);
    out.trailer.set("Root", root);
    if let Some(i) = info {
        out.trailer.set("Info", i);
    }
    out
}

/// Copies objects and everything they refer to, but only the allowed pages:
/// links to any other page become `null` instead of dragging that page along.
struct Copier<'a> {
    src: &'a Document,
    page_nodes: &'a HashSet<ObjectId>,
    map: HashMap<ObjectId, ObjectId>,
    queue: Vec<ObjectId>,
    /// Give copies new numbers starting here; `None` keeps the old ones.
    next_id: Option<u32>,
    /// Leave out what has no influence on how the page looks.
    for_display: bool,
    out: Vec<(ObjectId, Object)>,
}

impl<'a> Copier<'a> {
    fn new(src: &'a Document, page_nodes: &'a HashSet<ObjectId>) -> Self {
        Self { src, page_nodes, map: HashMap::new(), queue: vec![], next_id: None, for_display: false, out: vec![] }
    }

    fn enqueue(&mut self, id: ObjectId) -> ObjectId {
        if let Some(new) = self.map.get(&id) {
            return *new;
        }
        let new = match &mut self.next_id {
            Some(n) => {
                *n += 1;
                (*n - 1, 0)
            }
            None => id,
        };
        self.map.insert(id, new);
        self.queue.push(id);
        new
    }

    fn allow_page(&mut self, id: ObjectId) -> ObjectId {
        self.enqueue(id)
    }

    fn map_object(&mut self, o: &Object) -> Object {
        match o {
            Object::Reference(id) => {
                if let Some(new) = self.map.get(id) {
                    return (*new).into();
                }
                let is_page = self.page_nodes.contains(id)
                    || self.src.objects.get(id).and_then(|o| o.as_dict().ok()).is_some_and(|d| {
                        matches!(d.get(b"Type").and_then(|t| t.as_name()), Ok(b"Page" | b"Pages"))
                    });
                if is_page || !self.src.objects.contains_key(id) {
                    return Object::Null;
                }
                self.enqueue(*id).into()
            }
            Object::Array(a) => Object::Array(a.iter().map(|o| self.map_object(o)).collect()),
            Object::Dictionary(d) => Object::Dictionary(self.map_dict(d)),
            Object::Stream(s) => {
                let mut copy = s.clone();
                copy.dict = self.map_dict(&s.dict);
                if self.for_display {
                    self.widen_steps(&s.dict, &mut copy.dict);
                }
                Object::Stream(copy)
            }
            other => other.clone(),
        }
    }

    /// PDFium draws every tile of a pattern. If they are almost on top of each
    /// other, that would go on for hours, and nothing else could be drawn.
    fn widen_steps(&self, tile: &Dictionary, copy: &mut Dictionary) {
        let Some([x0, y0, x1, y1]) = self.src.numbers(tile, b"BBox") else { return };
        for (key, size) in [(&b"XStep"[..], x1 - x0), (b"YStep", y1 - y0)] {
            let least = MIN_TILE_STEP * size.abs();
            if let Some(step) = num_of(self.src.look(tile, key)).filter(|s| s.abs() < least) {
                copy.set(key, least.copysign(step));
            }
        }
    }

    fn map_dict(&mut self, d: &Dictionary) -> Dictionary {
        let is = |key: &[u8], v: &[u8]| d.get(key).and_then(|o| o.as_name()).is_ok_and(|n| n == v);
        // Only for these kinds: elsewhere the same keys can be resource names.
        let skip: &[&[u8]] = if !self.for_display {
            &[]
        } else if is(b"Type", b"Page") {
            &[b"Metadata", b"PieceInfo", b"Thumb", b"StructParents", b"B", b"AA"]
        } else if is(b"Subtype", b"Widget") {
            &[b"Parent", b"AA", b"A"]
        } else {
            &[]
        };
        let is_field = self.for_display && is(b"Subtype", b"Widget");
        let mut out = Dictionary::new();
        for (k, v) in d {
            if !skip.contains(&&k[..]) {
                out.set(k.clone(), self.map_object(v));
            }
        }
        if is_field {
            // PDFium leaves out fields of forms, but not other things that look the same.
            out.set("Subtype", "Stamp");
        }
        out
    }

    fn run(&mut self) {
        while let Some(id) = self.queue.pop() {
            let new = self.map[&id];
            let obj = match self.src.objects.get(&id) {
                Some(Object::Dictionary(d)) if self.page_nodes.contains(&id) => {
                    let mut d = d.clone();
                    d.remove(b"Parent");
                    self.map_object(&d.into())
                }
                Some(o) => self.map_object(o),
                None => continue,
            };
            self.out.push((new, obj));
        }
    }
}
