import type { CellDto } from "../../../../crates/busfactory-bridge/bindings/CellDto";

// A value nobody recorded says "missing" and why, in words: never a blank and never a zero.
export function Cell({ cell }: { cell: CellDto | null }) {
  if (!cell) return <td />;
  return (
    <td className="replay__cell" data-missing={cell.missing}>
      {cell.missing ? `missing: ${cell.text}` : cell.text}
    </td>
  );
}
