import { Button } from "@sharedui/react-primitives";
import { useId } from "react";

// A control that is off says why, in text beside it and as the button's description, never only
// in a tooltip. `blocked` is the host's reason; the UI does not make one up.
export function Control({ label, blocked, busy, onClick }: { label: string; blocked: string | null; busy?: boolean; onClick: () => void }) {
  const reason = useId();
  return (
    <span className="control">
      <Button size="sm" disabled={blocked !== null || busy} aria-describedby={blocked ? reason : undefined} onClick={onClick}>
        {label}
      </Button>
      {blocked && (
        <span id={reason} className="muted">
          {blocked}
        </span>
      )}
    </span>
  );
}
