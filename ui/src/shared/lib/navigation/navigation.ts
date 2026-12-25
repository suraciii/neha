// Browser navigation boundary for cross-origin page transitions and reading the
// current Space host. Kept behind one object so tests can observe navigation
// without redefining the non-configurable `window.location`.
export const browserLocation = {
  hostname(): string {
    return window.location.hostname;
  },
  host(): string {
    return window.location.host;
  },
  assign(url: string): void {
    window.location.assign(url);
  },
  replace(url: string): void {
    window.location.replace(url);
  },
  reload(): void {
    window.location.reload();
  },
};
