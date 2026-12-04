import { describe, expect, test } from "bun:test";
import {
  createEmbedBeacon,
  isValidDocumentSession,
  KANEO_EMBED_CHANNEL,
  KANEO_EMBED_ORIGIN,
} from "../webapp/embed-beacon.js";

function fakeWindow(href, { framed = true } = {}) {
  const messages = [];
  const listeners = new Set();
  const parent = {
    postMessage(payload, targetOrigin) {
      messages.push({ payload, targetOrigin });
    },
  };
  const win = {
    location: { href },
    parent: null,
    addEventListener(type, listener) {
      if (type === "message") listeners.add(listener);
    },
    removeEventListener(type, listener) {
      if (type === "message") listeners.delete(listener);
    },
    dispatch(event) {
      for (const listener of [...listeners]) listener(event);
    },
  };
  win.parent = framed ? parent : win;
  return { win, parent, messages, listeners };
}

function hello(win, { source = win.parent, origin = KANEO_EMBED_ORIGIN } = {}) {
  win.dispatch({
    source,
    origin,
    data: { channel: KANEO_EMBED_CHANNEL, type: "hello" },
  });
}

describe("Sheet session envelope validation (Revision 1 review S3)", () => {
  const valid = {
    token: "collab-token",
    document: "doc-1",
    title: "Budget.xlsx",
    collab: "wss://sheet.quoc.app/collab",
    editable: true,
    role: "edit",
    isOwner: true,
  };

  test("accepts a complete session for the requested document", () => {
    expect(
      isValidDocumentSession(valid, "doc-1", "https://sheet.quoc.app/d/0000000000000001"),
    ).toBe(true);
  });

  test("rejects empty/malformed/mismatched session envelopes", () => {
    expect(isValidDocumentSession({}, "doc-1", "https://sheet.quoc.app/d/0000000000000001")).toBe(false);
    expect(isValidDocumentSession({ ...valid, token: "" }, "doc-1", "https://sheet.quoc.app/d/0000000000000001")).toBe(false);
    expect(isValidDocumentSession({ ...valid, title: "  " }, "doc-1", "https://sheet.quoc.app/d/0000000000000001")).toBe(false);
    expect(isValidDocumentSession({ ...valid, document: "other" }, "doc-1", "https://sheet.quoc.app/d/0000000000000001")).toBe(false);
    expect(isValidDocumentSession({ ...valid, collab: "javascript:alert(1)" }, "doc-1", "https://sheet.quoc.app/d/0000000000000001")).toBe(false);
    expect(isValidDocumentSession({ ...valid, role: "admin" }, "doc-1", "https://sheet.quoc.app/d/0000000000000001")).toBe(false);
  });
});

describe("Sheet Kaneo embed beacon (Revision 1 review hardening)", () => {
  test("top-level page stays inert", () => {
    const { win, messages, listeners } = fakeWindow("https://sheet.quoc.app/", { framed: false });
    const beacon = createEmbedBeacon(win);
    hello(win);
    beacon.route();
    expect(messages).toHaveLength(0);
    expect(listeners.size).toBe(0);
  });

  test("accepts hello only from the real parent and exact Kaneo origin", () => {
    const { win, messages } = fakeWindow("https://sheet.quoc.app/");
    const beacon = createEmbedBeacon(win);
    hello(win, { source: {} });
    hello(win, { origin: "https://evil.example" });
    expect(messages).toHaveLength(0);
    hello(win);
    expect(messages).toHaveLength(1);
    expect(messages[0]).toEqual({
      payload: {
        channel: KANEO_EMBED_CHANNEL,
        type: "route",
        url: "https://sheet.quoc.app/",
      },
      targetOrigin: KANEO_EMBED_ORIGIN,
    });
  });

  test("document URL remains unknown until confirmed; 404 survives a hello race", () => {
    const href = "https://sheet.quoc.app/d/0000000000000002";
    const { win, messages } = fakeWindow(href);
    const beacon = createEmbedBeacon(win);

    // Fetch in progress / transient failure: hello must not store the URL.
    hello(win);
    expect(messages).toHaveLength(0);
    beacon.unknown();
    expect(messages).toHaveLength(0);

    // A later definitive 404 is sent immediately once the parent is gated.
    beacon.notFound();
    expect(messages.at(-1)?.payload).toEqual({
      channel: KANEO_EMBED_CHANNEL,
      type: "not-found",
      url: href,
    });
  });

  test("definitive not-found before hello is preserved and answered after hello", () => {
    const href = "https://sheet.quoc.app/d/0000000000000002";
    const { win, messages } = fakeWindow(href);
    const beacon = createEmbedBeacon(win);
    beacon.unknown();
    beacon.notFound();
    expect(messages).toHaveLength(0);
    hello(win);
    expect(messages).toHaveLength(1);
    expect(messages[0].payload.type).toBe("not-found");
  });

  test("transient errors stay unknown and never overwrite the restore target", () => {
    const { win, messages } = fakeWindow("https://sheet.quoc.app/d/0000000000000001");
    const beacon = createEmbedBeacon(win);
    beacon.unknown();
    hello(win);
    beacon.unknown(); // 401/403/429/5xx/network/JSON parse paths
    expect(messages).toHaveLength(0);
  });

  test("strips share/token query values and fragments from beacon URLs", () => {
    const { win, messages } = fakeWindow(
      "https://sheet.quoc.app/d/0000000000000001?share=bearer-secret&token=query-secret#access_token=fragment-secret",
    );
    const beacon = createEmbedBeacon(win);
    beacon.unknown();
    hello(win);
    beacon.route();
    expect(messages.at(-1)?.payload).toEqual({
      channel: KANEO_EMBED_CHANNEL,
      type: "route",
      url: "https://sheet.quoc.app/d/0000000000000001",
    });
    expect(JSON.stringify(messages)).not.toContain("bearer-secret");
    expect(JSON.stringify(messages)).not.toContain("query-secret");
    expect(JSON.stringify(messages)).not.toContain("fragment-secret");
  });

  test("unknown bearer-looking paths are never forwarded or treated as deleted files", () => {
    const { win, messages } = fakeWindow(
      "https://sheet.quoc.app/share/path-bearer-token?token=query-secret",
    );
    const beacon = createEmbedBeacon(win);
    beacon.unknown();
    hello(win);
    beacon.route();
    expect(messages).toHaveLength(0);

    beacon.notFound();
    expect(messages).toHaveLength(0);
    expect(JSON.stringify(messages)).not.toContain("path-bearer-token");
    expect(JSON.stringify(messages)).not.toContain("query-secret");
  });

  test("64-hex share token cannot masquerade as a document id path", () => {
    const token = "a".repeat(64);
    const { win, messages } = fakeWindow(`https://sheet.quoc.app/d/${token}`);
    const beacon = createEmbedBeacon(win);
    beacon.unknown();
    hello(win);
    beacon.route();
    expect(messages).toHaveLength(0);
    beacon.notFound();
    expect(messages).toHaveLength(0);
    expect(JSON.stringify(messages)).not.toContain(token);
  });

  test("confirmed route beacons after hello and dispose removes listener", () => {
    const { win, messages, listeners } = fakeWindow("https://sheet.quoc.app/d/0000000000000001");
    const beacon = createEmbedBeacon(win);
    beacon.unknown();
    hello(win);
    beacon.route();
    expect(messages.at(-1)?.payload).toEqual({
      channel: KANEO_EMBED_CHANNEL,
      type: "route",
      url: "https://sheet.quoc.app/d/0000000000000001",
    });
    beacon.dispose();
    expect(listeners.size).toBe(0);
  });
});
