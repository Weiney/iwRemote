import "./shared/theme.css";

export { mountIwrApp, type MountOptions } from "./app/mount";
export { ViewerPage, type ViewerPageProps } from "./viewer/ViewerPage";
export { AdapterContext, PeerFactoryContext, useAdapter, usePeerFactory, type PeerFactory } from "./shared/context";
export { LanguageContext, translate, useT, type TFunction } from "./shared/i18n";
export { createMockAdapter, type MockAdapter } from "./dev/mock-adapter";
