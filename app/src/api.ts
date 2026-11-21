// Typed wrappers around the Tauri commands in src-tauri/src/lib.rs.
// (To be replaced by generated bindings via tauri-specta, design §2.)
import { invoke } from "@tauri-apps/api/core";

export interface LibraryInfo {
  root: string;
  name: string;
  kind: string;
  levels: string[];
  template: string;
}

export interface PresetInfo {
  id: string;
  label: string;
  description: string;
}

export const api = {
  coreVersion: () => invoke<string>("core_version"),
  presets: () => invoke<PresetInfo[]>("presets"),
  libraryCreate: (root: string, name: string, kind: string) =>
    invoke<LibraryInfo>("library_create", { root, name, kind }),
  libraryOpen: (root: string) => invoke<LibraryInfo>("library_open", { root }),
};
