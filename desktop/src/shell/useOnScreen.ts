import { useEffect, useRef, useState } from "react";

// Every workspace stays mounted and the inactive ones are only hidden, so a view that needs a real
// size, or that is too costly to redraw unseen, asks whether it is on screen. Without an
// IntersectionObserver (jsdom) it counts as on screen.
export function useOnScreen() {
  const ref = useRef<HTMLDivElement>(null);
  const [onScreen, setOnScreen] = useState(typeof IntersectionObserver === "undefined");
  useEffect(() => {
    if (typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver((entries) => setOnScreen(entries[entries.length - 1].isIntersecting));
    observer.observe(ref.current!);
    return () => observer.disconnect();
  }, []);
  return [ref, onScreen] as const;
}
