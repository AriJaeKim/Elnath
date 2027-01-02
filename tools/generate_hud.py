"""Original MIT HUD plates. Draw at 3x for antialiased diagonal edges."""
from pathlib import Path

OUT = Path(__file__).resolve().parents[1] / "assets/textures"
INK = "#10121f"
CHALK = "#fff9ed"
LIME = "#d7ff39"
CORAL = "#ff5266"
AQUA = "#61f6de"


def plate(name, width, height, out=OUT):
    from PIL import Image, ImageDraw

    pic = Image.new("RGBA", (3*width, 3*height))
    draw = ImageDraw.Draw(pic)

    def poly(color, *points):
        draw.polygon([(round(3*x), round(3*y)) for x,y in points], color)

    def slash(color, x, y, w, h, tilt=0.28):
        poly(color, (x+h*tilt,y), (x+w+h*tilt,y), (x+w,y+h), (x,y+h))

    def dots(x0, y0, w, h):
        for j in range(0, h, 6):
            for i in range(0, w, 6):
                r = (i/w)*1.8
                x, y = x0+i-j*.2, y0+j
                poly("#353749", (x-r,y), (x,y-r), (x+r,y), (x,y+r))

    if name == "region":
        poly(INK, (0,13),(17,0),(307,0),(285,50),(249,50),(230,107),(0,107))
        slash(AQUA, 7,103,214,4)
        dots(220,7,58,37)
        # Compass rose in a diamond.
        poly(LIME,(33,4),(61,27),(32,51),(5,27))
        poly(INK,(48,11),(36,39),(30,30),(17,32))
        poly(CHALK,(46,14),(30,30),(17,32))
        # Custom slanted block lettering. Coordinates are in logo units.
        letters = [
            [(0,0),(18,0),(18,6),(7,6),(7,10),(16,10),(16,15),(7,15),(7,19),(18,19),(18,25),(0,25)],
            [(0,0),(7,0),(7,19),(17,19),(17,25),(0,25)],
            [(0,0),(7,0),(15,13),(15,0),(22,0),(22,25),(15,25),(7,12),(7,25),(0,25)],
            [(0,25),(6,0),(18,0),(24,25),(16,25),(15,20),(9,20),(8,25)],
            [(0,0),(22,0),(22,6),(15,6),(15,25),(7,25),(7,6),(0,6)],
            [(0,0),(7,0),(7,9),(15,9),(15,0),(22,0),(22,25),(15,25),(15,15),(7,15),(7,25),(0,25)]]
        x = 65
        for i, letter in enumerate(letters):
            poly(CHALK, *((x+u+(25-v)*.18, 15+v) for u,v in letter))
            if i == 3:
                poly(INK,(x+15,20),(x+11,30),(x+16,30))
            x += max(u for u,v in letter)+3
        for x in [245,255,265]:
            slash(LIME,x,15,5,24,.44)
    elif name == "clock":
        slash(INK,0,0,212,36,.45)
        slash(LIME,4,3,43,30,.45)
        poly(INK,(34,6),(37,14),(46,17),(36,20),(31,30),(28,21),(19,18),(29,15))
        slash(CORAL,204,0,4,36,.45)
    elif name == "resident":
        poly(INK,(22,9),(347,9),(347,185),(332,201),(3,201),(3,61))
        dots(255,13,90,39)
        slash(CORAL,0,0,139,30,.52)
        slash(CHALK,147,0,6,30,.52)
        slash(CORAL,157,0,4,30,.52)
        # Speech bubble with two cutouts.
        poly(CHALK,(23,6),(43,6),(39,20),(31,20),(25,25),(26,20),(19,20))
        for x in [26,33]:
            slash(INK,x,11,3,4)
        slash(AQUA,16,67,310,2)
        slash(AQUA,3,197,90,4)
        for x in [294,305,316]:
            slash(CHALK,x,184,6,12,.6)
    else:
        slash(INK,0,0,width-21,height,.47)
        slash(LIME,0,0,5,height,.47)
        for x,w in [(25,58),(157,47),(292,87)]:
            slash(LIME,x,8,w,28)
    pic.resize((width,height), Image.Resampling.LANCZOS).save(Path(out) / f"{name}.png")


def main(out=OUT):
    out = Path(out)
    out.mkdir(parents=True, exist_ok=True)
    plate("region", 308, 108, out=out)
    plate("clock", 230, 36, out=out)
    plate("resident", 348, 202, out=out)
    plate("controls", 460, 44, out=out)


if __name__ == "__main__":
    main()
