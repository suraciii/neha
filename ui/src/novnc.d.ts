// noVNC ships JavaScript modules without type declarations. The panel uses one
// entry point, and the wrapper in `pages/chat/model/screen.ts` states what it
// needs.
declare module "@novnc/novnc" {
  const RFB: new (
    target: HTMLElement,
    urlOrChannel: string | object,
    options?: Record<string, unknown>,
  ) => {
    viewOnly: boolean;
    // noVNC focuses its canvas on mousedown and touchstart even in view-only
    // mode. A screen driven through the panel's own text bridge turns this off
    // so clicking the picture never steals the hidden field's focus.
    focusOnClick: boolean;
    qualityLevel: number;
    compressionLevel: number;
    addEventListener(name: string, listener: (event: Event) => void): void;
    removeEventListener(name: string, listener: (event: Event) => void): void;
    disconnect(): void;
  };
  export default RFB;
}
