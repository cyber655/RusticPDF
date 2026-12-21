from PIL import Image, ImageDraw
from reportlab.pdfgen import canvas
im=Image.new("RGB",(300,200),"white"); d=ImageDraw.Draw(im)
d.rectangle((0,0,150,100),fill="red"); d.rectangle((150,0,300,100),fill="green"); d.rectangle((0,100,150,200),fill="blue"); d.rectangle((150,100,300,200),fill="orange")
im.save("pic.png"); im.save("pic.jpg")
c=canvas.Canvas("forms_and_clips.pdf",pagesize=(595,842),invariant=1)
c.setFont("Helvetica",18); c.drawString(72,760,"Hello standard font world")
c.saveState(); p=c.beginPath(); p.circle(200,560,70); c.clipPath(p,stroke=0); c.drawImage("pic.png",100,480,200,150); c.restoreState()
c.beginForm("F"); c.setFont("Times-Roman",16); c.drawString(72,400,"Text nested in a form"); c.drawImage("pic.jpg",300,350,120,80); c.endForm(); c.doForm("F")
from reportlab.lib.colors import red,blue
c.saveState(); p=c.beginPath(); p.rect(72,120,300,60); c.clipPath(p,stroke=0); c.linearGradient(72,120,372,120,[red,blue],extend=False); c.restoreState()
c.showPage(); c.setPageRotation(90); c.setFont("Helvetica",18); c.drawString(72,460,"Rotated page two"); c.showPage(); c.save()
