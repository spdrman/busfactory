import json
import sys

import pyte
from PIL import Image, ImageDraw, ImageFont

FONT_DIR = "/usr/share/fonts/truetype/dejavu"
SIZE = 14
STEP_MS = 80
COLOURS = 48
MARGIN = 2
DEFAULT_FG = "c0caf5"
DEFAULT_BG = "1a1b26"

NORMAL = ["15161e", "f7768e", "9ece6a", "e0af68", "7aa2f7", "bb9af7", "7dcfff", "a9b1d6"]
BRIGHT = ["414868", "f7768e", "9ece6a", "e0af68", "7aa2f7", "bb9af7", "7dcfff", "c0caf5"]
NAMED = {pyte.graphics.FG_ANSI[30 + i]: NORMAL[i] for i in range(8)}
NAMED.update({pyte.graphics.FG_AIXTERM[90 + i]: BRIGHT[i] for i in range(8)})


def rgb(value, default):
    if value == "default":
        value = default
    value = NAMED.get(value, value)
    return tuple(int(value[i:i + 2], 16) for i in (0, 2, 4))


def main(cast_path, out_path, last_hold):
    lines = open(cast_path).read().splitlines()
    header = json.loads(lines[0])
    events = [json.loads(line) for line in lines[1:]]
    cols, rows = header["width"], header["height"]
    regular = ImageFont.truetype(FONT_DIR + "/DejaVuSansMono.ttf", SIZE)
    bold = ImageFont.truetype(FONT_DIR + "/DejaVuSansMono-Bold.ttf", SIZE)
    cell_w = round(regular.getlength("M"))
    ascent, descent = regular.getmetrics()
    cell_h = ascent + descent + 1
    pad = 6
    width, height = (cols - 2 * MARGIN) * cell_w + 2 * pad, rows * cell_h + 2 * pad
    background = rgb("default", DEFAULT_BG)
    screen = pyte.Screen(cols, rows)
    stream = pyte.Stream(screen)
    steps = int((events[-1][0] + last_hold) * 1000 / STEP_MS)
    cursor = 0
    sequence = []
    images = {}
    for index in range(steps):
        moment = index * STEP_MS / 1000
        while cursor < len(events) and events[cursor][0] <= moment:
            stream.feed(events[cursor][2])
            cursor += 1
        key = tuple(
            tuple((c.data, c.fg, c.bg, c.bold, c.reverse) for c in (screen.buffer[y][x] for x in range(MARGIN, cols - MARGIN)))
            for y in range(rows)
        )
        if key not in images:
            image = Image.new("RGB", (width, height), background)
            draw = ImageDraw.Draw(image)
            for y in range(rows):
                row = screen.buffer[y]
                for x in range(MARGIN, cols - MARGIN):
                    c = row[x]
                    fg, bg = rgb(c.fg, DEFAULT_FG), rgb(c.bg, DEFAULT_BG)
                    if c.reverse:
                        fg, bg = bg, fg
                    px, py = pad + (x - MARGIN) * cell_w, pad + y * cell_h
                    if bg != background:
                        draw.rectangle([px, py, px + cell_w - 1, py + cell_h - 1], fill=bg)
                    if c.data.strip():
                        draw.text((px, py), c.data, font=bold if c.bold else regular, fill=fg)
            images[key] = image
        sequence.append(key)
    unique = list(images.values())
    picks = unique[:: max(1, len(unique) // 10)][:10]
    strip = Image.new("RGB", (width, height * len(picks)))
    for n, image in enumerate(picks):
        strip.paste(image, (0, n * height))
    palette = strip.quantize(colors=COLOURS, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE)
    frames, durations = [], []
    previous = None
    for key in sequence:
        if key == previous:
            durations[-1] += STEP_MS
            continue
        frames.append(images[key].quantize(palette=palette, dither=Image.Dither.NONE))
        durations.append(STEP_MS)
        previous = key
    frames[0].save(out_path, save_all=True, append_images=frames[1:], duration=durations, loop=0, optimize=False)
    print("frames", len(frames), "steps", steps, "size", width, height, "seconds", sum(durations) / 1000)


main(sys.argv[1], sys.argv[2], float(sys.argv[3]))
