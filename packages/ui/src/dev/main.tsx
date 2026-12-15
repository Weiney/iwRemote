import { mountIwrApp } from "../app/mount";
import { createMockAdapter } from "./mock-adapter";

// Dev entry: full UI against the in-memory adapter. Add ?kind=mobile or ?kind=web to preview other shells.
const kind = (new URLSearchParams(location.search).get("kind") ?? "desktop") as "desktop" | "mobile" | "web";
mountIwrApp(document.getElementById("root")!, createMockAdapter({ kind }));
