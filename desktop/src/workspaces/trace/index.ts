// Trace workspace: the execution graph, the timeline and the inspector over the run the host follows
// through the bridge (#310). Later trace slices of EPIC B grow here.
export { TraceContext, useTrace, type Selection, type TraceState } from "./context";
export { TimelineView } from "./TimelineView";
export { InspectorView } from "./InspectorView";
export { TraceWorkspace } from "./TraceWorkspace";
