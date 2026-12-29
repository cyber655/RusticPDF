//! Free fonts that come with the app: those that many documents are written in, and stand-ins
//! for some that not every computer has. Their licenses are next to them in `assets/fonts`,
//! and all of them allow this.

use crate::font::Style;

pub struct Family {
    pub style: Style,
    /// Name and file of the normal, bold and italic font. Some have no italic one.
    pub faces: &'static [(&'static str, &'static [u8])],
}

macro_rules! family {
    ($style:expr, $($name:literal),+) => {
        Family { style: $style, faces: &[$(($name, include_bytes!(concat!("../assets/fonts/", $name, ".ttf")))),+] }
    };
}

const SANS: Style = Style { serif: false, mono: false, bold: false, italic: false };
const SERIF: Style = Style { serif: true, ..SANS };
const MONO: Style = Style { mono: true, ..SANS };

// These are static, as each use of a constant would put one more copy of the files into the app.

/// Those that are looked for by name: many official documents are written in Noto Sans, but
/// hardly any computer has it. The others are like Arial and Times New Roman.
static NAMED: [Family; 3] = [
    family!(SANS, "NotoSans-Regular", "NotoSans-Bold", "NotoSans-Italic"),
    family!(SANS, "Arimo-Regular", "Arimo-Bold", "Arimo-Italic"),
    family!(SERIF, "Tinos-Regular", "Tinos-Bold", "Tinos-Italic"),
];

/// Their letters are as wide as those of the font that is named first.
pub static STAND_INS: [(&str, Family); 3] = [
    ("Calibri", family!(SANS, "Carlito-Regular", "Carlito-Bold", "Carlito-Italic")),
    ("Cambria", family!(SERIF, "Caladea-Regular", "Caladea-Bold", "Caladea-Italic")),
    ("Georgia", family!(SERIF, "Gelasio-Regular", "Gelasio-Bold", "Gelasio-Italic")),
];

/// Not as common in documents as the ones that computers have.
pub static OTHERS: [Family; 34] = [
    family!(SANS, "OpenSans-Regular", "OpenSans-Bold", "OpenSans-Italic"),
    family!(SANS, "Roboto-Regular", "Roboto-Bold", "Roboto-Italic"),
    family!(SANS, "RobotoCondensed-Regular", "RobotoCondensed-Bold", "RobotoCondensed-Italic"),
    family!(SANS, "Lato-Regular", "Lato-Bold", "Lato-Italic"),
    family!(SANS, "SourceSans3-Regular", "SourceSans3-Bold", "SourceSans3-Italic"),
    family!(SANS, "Montserrat-Regular", "Montserrat-Bold", "Montserrat-Italic"),
    family!(SANS, "Inter-Regular", "Inter-Bold", "Inter-Italic"),
    family!(SANS, "Poppins-Regular", "Poppins-Bold", "Poppins-Italic"),
    family!(SANS, "Raleway-Regular", "Raleway-Bold", "Raleway-Italic"),
    family!(SANS, "Nunito-Regular", "Nunito-Bold", "Nunito-Italic"),
    family!(SANS, "Ubuntu-Regular", "Ubuntu-Bold", "Ubuntu-Italic"),
    family!(SANS, "FiraSans-Regular", "FiraSans-Bold", "FiraSans-Italic"),
    family!(SANS, "IBMPlexSans-Regular", "IBMPlexSans-Bold", "IBMPlexSans-Italic"),
    family!(SANS, "PTSans-Regular", "PTSans-Bold", "PTSans-Italic"),
    family!(SANS, "WorkSans-Regular", "WorkSans-Bold", "WorkSans-Italic"),
    family!(SANS, "DMSans-Regular", "DMSans-Bold", "DMSans-Italic"),
    family!(SANS, "TitilliumWeb-Regular", "TitilliumWeb-Bold", "TitilliumWeb-Italic"),
    family!(SANS, "Barlow-Regular", "Barlow-Bold", "Barlow-Italic"),
    family!(SANS, "LibreFranklin-Regular", "LibreFranklin-Bold", "LibreFranklin-Italic"),
    family!(SERIF, "NotoSerif-Regular", "NotoSerif-Bold", "NotoSerif-Italic"),
    family!(SERIF, "SourceSerif4-Regular", "SourceSerif4-Bold", "SourceSerif4-Italic"),
    family!(SERIF, "PTSerif-Regular", "PTSerif-Bold", "PTSerif-Italic"),
    family!(SERIF, "EBGaramond-Regular", "EBGaramond-Bold", "EBGaramond-Italic"),
    family!(SERIF, "Lora-Regular", "Lora-Bold", "Lora-Italic"),
    family!(SERIF, "PlayfairDisplay-Regular", "PlayfairDisplay-Bold", "PlayfairDisplay-Italic"),
    family!(SERIF, "LibreBaskerville-Regular", "LibreBaskerville-Bold", "LibreBaskerville-Italic"),
    family!(SERIF, "CrimsonText-Regular", "CrimsonText-Bold", "CrimsonText-Italic"),
    family!(SERIF, "RobotoSlab-Regular", "RobotoSlab-Bold"),
    family!(SERIF, "STIXTwoText-Regular", "STIXTwoText-Bold", "STIXTwoText-Italic"),
    family!(SERIF, "OldStandardTT-Regular", "OldStandardTT-Bold", "OldStandardTT-Italic"),
    family!(MONO, "Cousine-Regular", "Cousine-Bold", "Cousine-Italic"),
    family!(MONO, "RobotoMono-Regular", "RobotoMono-Bold", "RobotoMono-Italic"),
    family!(MONO, "SourceCodePro-Regular", "SourceCodePro-Bold", "SourceCodePro-Italic"),
    family!(MONO, "CourierPrime-Regular", "CourierPrime-Bold", "CourierPrime-Italic"),
];

pub fn all() -> impl Iterator<Item = &'static [u8]> {
    let families = NAMED.iter().chain(STAND_INS.iter().map(|(_, family)| family)).chain(&OTHERS);
    families.flat_map(|f| f.faces).map(|(_, file)| *file)
}

#[cfg(test)]
mod tests {
    use super::{NAMED, OTHERS, STAND_INS};
    use crate::sysfont::SystemFonts;

    #[test]
    fn all_fonts_have_their_names_and_can_be_put_into_a_file() {
        let mut fonts = SystemFonts::default();
        for family in NAMED.iter().chain(STAND_INS.iter().map(|(_, family)| family)).chain(&OTHERS) {
            for (name, _) in family.faces {
                let id = fonts.find(name, family.style, "Größe 12 €").unwrap();
                assert_eq!(fonts.face(id).unwrap().name, *name);
            }
        }
    }
}
