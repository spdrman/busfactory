// Ctrl/Cmd + K: type part of a command's name, arrows pick, Enter runs. The shared dialog holds
// focus inside while it is open and gives it back on close.
import { Dialog } from "@sharedui/react-primitives";
import { useState } from "react";

export interface PaletteCommand {
  id: string;
  label: string;
  run: () => void;
}

export function CommandPalette({ commands, onClose }: { commands: PaletteCommand[]; onClose: () => void }) {
  const [query, setQuery] = useState("");
  const [at, setAt] = useState(0);
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const shown = commands.filter((c) => words.every((w) => c.label.toLowerCase().includes(w)));
  const active = shown.length ? ((at % shown.length) + shown.length) % shown.length : -1;

  const pick = (c: PaletteCommand) => {
    onClose();
    // After the dialog has given focus back, so a command that moves focus keeps it.
    setTimeout(c.run, 0);
  };
  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      setAt(active + (e.key === "ArrowDown" ? 1 : -1));
    } else if (e.key === "Enter" && active >= 0) {
      e.preventDefault();
      pick(shown[active]);
    }
  };

  return (
    <Dialog open onClose={onClose} title="Command palette">
      <input
        data-autofocus
        className="ui-input palette__input"
        role="combobox"
        aria-label="Command"
        aria-expanded="true"
        aria-controls="palette-list"
        aria-activedescendant={active < 0 ? undefined : `palette-${shown[active].id}`}
        value={query}
        onChange={(e) => {
          setQuery(e.target.value);
          setAt(0);
        }}
        onKeyDown={onKeyDown}
      />
      <ul id="palette-list" role="listbox" aria-label="Commands" className="palette__list">
        {shown.map((c, i) => (
          <li
            key={c.id}
            id={`palette-${c.id}`}
            role="option"
            aria-selected={i === active}
            ref={i === active ? (el) => el?.scrollIntoView?.({ block: "nearest" }) : undefined}
            onClick={() => pick(c)}
          >
            {c.label}
          </li>
        ))}
      </ul>
      {!shown.length && <p className="muted">No command matches.</p>}
    </Dialog>
  );
}
