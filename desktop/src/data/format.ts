// Time between two of busfactory's clock readings, or what is missing.
export function duration(start: string | null, end: string | null): string {
  if (start === null) return "duration unknown";
  if (end === null) return "not ended";
  const ms = Date.parse(end) - Date.parse(start);
  if (!Number.isFinite(ms) || ms < 0) return "duration unknown";
  return ms < 1000 ? `${ms} ms` : ms < 60_000 ? `${(ms / 1000).toFixed(1)} s` : `${Math.floor(ms / 60_000)} min ${Math.round((ms % 60_000) / 1000)} s`;
}
