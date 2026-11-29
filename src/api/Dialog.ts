import { open } from "@tauri-apps/plugin-dialog";
import { showApiError } from "./ToastError";
import { isLinux } from "../lib/platform";

export const gameFileExtensions = isLinux ? [] : ["exe"];
export const appFileExtensions = isLinux ? [] : ["exe", "cmd", "bat"];

export const imageFileExtensions = [
  "jpg",
  "jpeg",
  "png",
  "webp",
  "gif",
  "bmp",
  "avif",
  "svg",
  "tif",
  "tiff",
];

interface SelectSingleFileOptions {
  filterName: string;
  extensions: string[];
}

export async function selectSingleFile({
  filterName,
  extensions,
}: SelectSingleFileOptions): Promise<string | null> {
  try {
    const selectedPath = await open({
      multiple: false,
      directory: false,
      filters: extensions.length ? [{ name: filterName, extensions }] : undefined,
    });

    return typeof selectedPath === "string" ? selectedPath : null;
  } catch (error) {
    showApiError(error);
    return null;
  }
}

export async function selectDirectory(): Promise<string | null> {
  try {
    const selectedPath = await open({ multiple: false, directory: true });
    return typeof selectedPath === "string" ? selectedPath : null;
  } catch (error) {
    showApiError(error);
    return null;
  }
}
