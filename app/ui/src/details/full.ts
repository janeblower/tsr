// Older Safari has names of its own, and an iPhone lets only the video itself take the screen.
type Page = Document & { webkitFullscreenElement?: Element | null; webkitExitFullscreen?: () => void };
type Stage = HTMLElement & { webkitRequestFullscreen?: () => void };
type Film = HTMLVideoElement & { webkitEnterFullscreen?: () => void };
/** Only phones turn the screen. */
type Turning = ScreenOrientation & { lock?: (to: "landscape") => Promise<void> };

export const canFull = (): boolean =>
  document.fullscreenEnabled || "webkitRequestFullscreen" in HTMLElement.prototype || "webkitEnterFullscreen" in HTMLVideoElement.prototype;

export function isFull(stage: Element | undefined): boolean {
  const page: Page = document;
  const shown = page.fullscreenElement ?? page.webkitFullscreenElement;
  return Boolean(shown) && shown === stage;
}

export async function enterFull(stage: Stage, film: Film): Promise<void> {
  try {
    if (!("requestFullscreen" in HTMLElement.prototype)) {
      if (stage.webkitRequestFullscreen) {
        stage.webkitRequestFullscreen();
      } else {
        film.webkitEnterFullscreen?.();
      }
      return;
    }
    await stage.requestFullscreen();
    if (film.videoWidth > film.videoHeight) {
      const turning: Turning | undefined = screen.orientation;
      await turning?.lock?.("landscape");
    }
  } catch {
    // It stays as it is.
  }
}

export function leaveFull(): void {
  const page: Page = document;
  if ("exitFullscreen" in Document.prototype) {
    void page.exitFullscreen();
  } else {
    page.webkitExitFullscreen?.();
  }
}
