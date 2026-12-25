Review the busfactory route `{{name}}`. Here is the file, and what `route_validate` says about it:

{{file}}

{{findings}}

Look for these, and say which stop each one is about:

- A summary that no later stop reads (the stop does work nobody uses).
- A gate that cannot block: it never exits 2, or it checks something the stop does not change.
- `on_fail` on the wrong stop: on the first stop, on a stop that does not verify anything, or after a gate that would run again on every retry.
- A prompt that pastes `{{prev.summary}}` when it needs a particular stop's summary.
- A driver whose role cannot do what its prompt asks (a read-only driver told to edit files).

Finish with the changes you would make, as a short list. Do not write the file unless asked.
