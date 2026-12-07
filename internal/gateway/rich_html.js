(() => {
  const send = (method, params, id) => {
    if (parent !== window) parent.postMessage({ jsonrpc: "2.0", method, params, ...(id === undefined ? {} : { id }) }, "*");
  };
  addEventListener("message", ({ source, data }) => {
    if (parent === window || source !== parent || data?.jsonrpc !== "2.0" || data.method !== "ui/notifications/host-context-changed") return;
    const { theme, styles } = data.params ?? {};
    if (theme !== "light" && theme !== "dark") return;
    const style = document.documentElement.style;
    style.colorScheme = theme;
    for (const [name, value] of Object.entries(styles?.variables ?? {})) {
      if (name.startsWith("--") && typeof value === "string") style.setProperty(name, value);
    }
  });

  addEventListener("DOMContentLoaded", () => {
    const body = document.body;
    if (!body) return;
    new ResizeObserver(() => {
      const rect = body.getBoundingClientRect();
      const height = rect.bottom + scrollY + (parseFloat(getComputedStyle(body).marginBottom) || 0);
      if (height > 0) send("ui/notifications/size-changed", { height });
    }).observe(body, { box: "border-box" });
  }, { once: true });

  addEventListener("keydown", (event) => {
    if (event.isTrusted && event.key === "Escape" && !event.defaultPrevented && !event.isComposing && !document.querySelector(":modal")) {
      send("agentpack/close-render");
    }
  });

  let linkID = 0;
  const openLink = (event) => {
    if (event.button > 1) return;
    const anchor = event.composedPath().find(node => node instanceof Element && node.matches("a[href], area[href]"));
    if (!anchor) return;
    let url;
    try { url = new URL(anchor.getAttribute("href"), location.href); } catch { event.preventDefault(); return; }
    if (url?.href.includes("#") && url.href.split("#")[0] === location.href.split("#")[0]) return;
    event.preventDefault();
    if (event.isTrusted && (url?.protocol === "https:" || url?.protocol === "http:")) {
      send("ui/open-link", { url: url.href }, ++linkID);
    }
  };
  addEventListener("click", openLink, true);
  addEventListener("auxclick", openLink, true);
})();
