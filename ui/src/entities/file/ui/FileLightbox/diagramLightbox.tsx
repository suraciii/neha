import { createSignal, Show } from "solid-js";
import FileLightbox, { type FileLightboxImage } from "./FileLightbox";

export interface DiagramPreview {
  src: string;
  width: number;
  height: number;
  title: string;
}

// One shared host for a Markdown diagram opened in the site's FileLightbox.
// The diagram is a generated data URI, so it has no File id and no download
// action; the lightbox supplies zoom, pan, gestures, and history handling.
export function createDiagramLightbox() {
  const [current, setCurrent] = createSignal<FileLightboxImage | null>(null);
  const open = (diagram: DiagramPreview) => {
    setCurrent({ id: "", name: diagram.title, src: diagram.src });
  };
  const close = () => setCurrent(null);
  const host = () => (
    <Show when={current()} keyed>
      {(image) => <FileLightbox images={[image]} index={0} onClose={close} />}
    </Show>
  );
  return { open, close, host };
}
