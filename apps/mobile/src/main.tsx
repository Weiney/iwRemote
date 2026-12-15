import "./safe-area.css";
import { mountIwrApp } from "@iwr/ui";
import { createCapacitorAdapter } from "./capacitor-adapter";
import { version } from "../package.json";

const adapter = createCapacitorAdapter({ appVersion: version });
mountIwrApp(document.getElementById("root")!, adapter);
