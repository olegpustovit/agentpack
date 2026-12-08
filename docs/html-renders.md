# Inline HTML renders

For an interactive chart or dashboard in the current Agentpack chat, run `await tools.show({title, html})` inside `execute` before the final text reply. In direct MCP, call `show` with `{"title": "Results", "html": "<!doctype html><p>Results</p>"}`. Both forms use the calling ACP chat’s credentials. Provide a self-contained UTF-8 HTML document of 1–524,288 bytes, with inline CSS and JavaScript and embedded assets. Let the content determine its height and use a fluid width. Height is an integer hint in CSS pixels, defaults to 320 and clamps to 80–2,000. The existing card title rules apply.

The `rich_block` event keeps its existing title and adds `payload.html = {blob, title, height}`. The blob uses the existing `sha256:<hex>` reference. Verify the referenced bytes in the same session before appending the event. Archive retention follows the reference. The tool response contains only the existing success status.

The iframe loads `GET /api/sessions/{id}/blobs/{sha}?view=html`, with the existing `node` query when viewing a remote session. Only browser egress selects the HTML representation, after existing authorization and blob verification. Mesh transfers and normal downloads return the original blob bytes. The HTML response has an inline UTF-8 content type, no-store, nosniff, no-referrer, and its own CSP. Both the CSP and iframe sandbox grant only scripts. Inline scripts/styles and embedded image/font assets are permitted. Sandbox and CSP block browser fetches, external subresources, external frame loads, forms, and popups. Inline child documents inherit the restrictions. Direct navigation also gets the response sandbox.

The frame and host exchange JSON-RPC 2.0 messages. Each side checks the sender window. The host checks the opaque sender origin, validates parameters, and sends only theme data to the specific frame. The bootstrap injects before author scripts in the real head, preserves the doctype, and supports documents without an explicit head.

| Direction | Method | Parameters |
| --- | --- | --- |
| Host to frame | `ui/notifications/host-context-changed` | `{theme: "light" or "dark", styles: {variables}}`. Send on iframe load and resolved theme change. Variables include `--background`, `--foreground`, and `--primary`. |
| Frame to host | `ui/notifications/size-changed` | `{height}` from a content ResizeObserver. Accept finite positive heights and clamp to 80–2,000 CSS pixels. |
| Frame to host | `ui/open-link` | `{url}` and a JSON-RPC request ID. Intercept trusted anchor clicks, preserving same-document anchors. The host checks focus, transient activation and absolute HTTP(S), then opens with noopener and noreferrer and replies with the request ID and an empty result. |

Expand uses the host UI. When Escape is pressed inside a focused frame, the bootstrap sends an `agentpack/close-render` notification to close its expanded view. The page can use CSS theme variables or observe the root color scheme. The browser does the sizing and rendering. Local file inputs, browser preview tooling, precomputed width measurements and MCP Apps hosting are outside this version.
