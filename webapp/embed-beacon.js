// Kaneo embed beacon (SPEC-2026-12-04 Revision 1 T-r3).
//
// When a Sheet page is framed by the Kaneo workspace shell
// (https://kaneo.quoc.app), tell the shell which document is open so it can
// restore it across tab switches and full page reloads:
//
//   kaneo → iframe: { channel: "kaneo-embed", type: "hello" }
//   iframe → kaneo: { channel: "kaneo-embed", type: "route" | "not-found", url }
//
// Hello is accepted only from the real parent window and the exact Kaneo
// origin. Home pages are valid by construction; document pages start
// "unknown" and stay silent until their session fetch confirms a route or a
// 404 (review S2/B2/B3). 401/403/429/5xx, network errors, and malformed
// bodies must never erase the saved URL.

export const KANEO_EMBED_CHANNEL = "kaneo-embed";
export const KANEO_EMBED_ORIGIN = "https://kaneo.quoc.app";

/** Validate the document session envelope before the host page confirms its
 * route to Kaneo. A successful HTTP status with an empty/truncated response is
 * not proof the document exists (review S3). `baseUrl` is explicit so unit
 * tests do not need a browser global. */
export function isValidDocumentSession(session, expectedId, baseUrl) {
  if (!session || typeof session !== "object") return false;
  if (typeof session.token !== "string" || session.token.length === 0) return false;
  if (
    session.document !== expectedId ||
    typeof session.title !== "string" ||
    session.title.trim().length === 0
  ) return false;
  if (typeof session.editable !== "boolean") return false;
  if (session.role !== "edit" && session.role !== "view") return false;
  if (typeof session.isOwner !== "boolean") return false;
  try {
    const collabUrl = new URL(session.collab, baseUrl);
    return collabUrl.protocol === "ws:" || collabUrl.protocol === "wss:";
  } catch {
    return false;
  }
}

function isFramed(win) {
  try {
    return win.parent !== win;
  } catch {
    return true;
  }
}

/** Injectable beacon controller; exported for deterministic unit tests. */
export function createEmbedBeacon(win) {
  let kaneoGated = false;
  let pending = null;
  let disposed = false;

  try {
    const path = new URL(win.location.href).pathname;
    // The host home/list pages are valid routes by construction. A /d/<id>
    // page is not confirmed until its authenticated session fetch resolves.
    if (path === "/" || path === "/index.html") pending = "route";
  } catch {
    pending = null;
  }

  const safeUrl = () => {
    const url = new URL(win.location.href);
    if (url.origin !== "https://sheet.quoc.app") return null;
    const safePath =
      url.pathname === "/" ||
      url.pathname === "/index.html" ||
      /^\/d\/[0-9a-f]{16}$/i.test(url.pathname);
    // Unknown or bearer-looking paths are not evidence that a previously
    // restored owner document was deleted, so never turn them into a root
    // not-found message.
    if (!safePath) return null;
    url.username = "";
    url.password = "";
    // Sheet document identity is in /d/<id>; no query/fragment is needed to
    // restore it. In particular, never send or persist a share/auth token.
    url.search = "";
    url.hash = "";
    return url.toString();
  };

  const post = (type) => {
    if (!kaneoGated || disposed) return;
    try {
      const url = safeUrl();
      if (!url) return;
      win.parent.postMessage(
        { channel: KANEO_EMBED_CHANNEL, type, url },
        KANEO_EMBED_ORIGIN,
      );
    } catch {
      /* parent gone or refused the origin — the beacon stays best-effort */
    }
  };

  const setPending = (type) => {
    pending = type;
    // Re-affirm immediately when the outcome lands after the handshake.
    if (type !== null) post(type);
  };

  const onMessage = (event) => {
    if (!event || event.origin !== KANEO_EMBED_ORIGIN) return;
    // A same-origin sibling/opener may hold a reference to this frame; only
    // the actual parent can activate the beacon and receive its URLs.
    if (event.source !== win.parent) return;
    const data = event.data;
    if (!data || typeof data !== "object") return;
    if (data.channel !== KANEO_EMBED_CHANNEL || data.type !== "hello") return;
    kaneoGated = true;
    if (pending !== null) post(pending);
  };

  if (!isFramed(win)) {
    disposed = true;
  } else {
    win.addEventListener("message", onMessage);
  }

  return {
    route() {
      setPending("route");
    },
    notFound() {
      setPending("not-found");
    },
    unknown() {
      setPending(null);
    },
    dispose() {
      disposed = true;
      kaneoGated = false;
      win.removeEventListener?.("message", onMessage);
    },
  };
}

const inertBeacon = {
  route() {},
  notFound() {},
  unknown() {},
};

// Install exactly one page-owned controller in a browser. The exported
// controller factory above lets tests exercise the same protocol with a fake
// window without importing or mutating a real DOM global.
const activeBeacon = typeof window === "undefined" ? inertBeacon : createEmbedBeacon(window);

export function embedBeaconRoute() {
  activeBeacon.route();
}

export function embedBeaconNotFound() {
  activeBeacon.notFound();
}

export function embedBeaconUnknown() {
  activeBeacon.unknown();
}
