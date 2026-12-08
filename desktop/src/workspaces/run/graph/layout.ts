// A tree layout that wraps wide fan-outs into rows, so a lead with hundreds of children is a block
// and not a line. It depends only on the visible tree, so appends move little.
import type { Shown } from "./model";

export const NODE_W = 230;
export const NODE_H = 84;
const GAP_X = 24;
const GAP_Y = 56;
const COLUMNS = 6;

interface Box {
  width: number;
  height: number;
  /** Top left of every node in the box, relative to it. */
  at: [string, number, number][];
}

export function layout(shown: Shown[]): Map<string, { x: number; y: number }> {
  const children = new Map<string | null, string[]>();
  for (const s of shown) {
    const list = children.get(s.parent);
    if (list) list.push(s.key);
    else children.set(s.parent, [s.key]);
  }
  const row = (boxes: Box[]): Box => {
    const at: Box["at"] = [];
    let x = 0;
    let y = 0;
    let tall = 0;
    let width = 0;
    boxes.forEach((b, i) => {
      if (i > 0 && i % COLUMNS === 0) {
        x = 0;
        y += tall + GAP_Y / 2;
        tall = 0;
      }
      for (const [k, bx, by] of b.at) at.push([k, x + bx, y + by]);
      x += b.width + GAP_X;
      tall = Math.max(tall, b.height);
      width = Math.max(width, x - GAP_X);
    });
    return { width, height: y + tall, at };
  };
  const tree = (key: string): Box => {
    const kids = children.get(key);
    if (!kids) return { width: NODE_W, height: NODE_H, at: [[key, 0, 0]] };
    const below = row(kids.map(tree));
    const width = Math.max(NODE_W, below.width);
    const shift = (width - below.width) / 2;
    return {
      width,
      height: NODE_H + GAP_Y + below.height,
      at: [[key, (width - NODE_W) / 2, 0], ...below.at.map(([k, x, y]): Box["at"][number] => [k, x + shift, y + NODE_H + GAP_Y])],
    };
  };
  return new Map(row((children.get(null) ?? []).map(tree)).at.map(([k, x, y]) => [k, { x, y }]));
}
