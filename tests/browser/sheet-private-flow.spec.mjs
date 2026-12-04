// Sheet private-host integration (SPEC-2026-11-22-sheet-private-product).
//
// This drives the real host, real collaboration server, real editor iframe and
// separate browser contexts. The host's test store is a fresh OS-temp directory
// from playwright.config.mjs; it never touches the owner's repository data/.

import { expect, test } from "@playwright/test";

const HOST_PORT = Number(process.env.OPENCALC_HOST_PORT ?? 8127);
const HOST = `http://127.0.0.1:${HOST_PORT}`;
const OWNER_SECRET = "browser-smoke-owner-secret";

async function loginOwner(page) {
  await page.goto(`${HOST}/`);
  await expect(page.locator("#owner-login")).toBeVisible();
  await page.getByLabel("Mã truy cập").fill(OWNER_SECRET);
  await page.getByRole("button", { name: "Mở workspace" }).click();
  await expect(page).toHaveURL(`${HOST}/`);
  await expect(page.locator("#query")).toBeVisible();
}

async function createDocument(page, title) {
  return page.evaluate(async (title) => {
    const response = await fetch("/api/documents", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ title }),
    });
    if (!response.ok) throw new Error(`create failed: ${response.status}`);
    return response.json();
  }, title);
}

async function openDocument(page, path) {
  await page.goto(`${HOST}${path}`);
  await expect(page.locator("#title")).not.toHaveText("…");
  await page.waitForFunction(() => {
    const frame = document.querySelector("#frame");
    return typeof frame?.contentWindow?.opencalcEditor?.wasmApi === "function";
  });
  await expect(page.frameLocator("#frame").locator("#grid")).toBeVisible();
  await expect.poll(() => page.locator("#status").textContent()).toMatch(/connected|live|Đã kết nối/i);
}

async function readCell(page, row = 0, column = 0) {
  return page.frameLocator("#frame").locator("#grid").evaluate(
    (_, [r, c]) => window.opencalcEditor.wasmApi().session_cell_input(0, r, c),
    [row, column],
  );
}

async function lastModified(page, id, title) {
  return page.evaluate(async ({ id, title }) => {
    const response = await fetch(`/api/documents?q=${encodeURIComponent(title)}&limit=50`);
    const result = await response.json();
    return result.documents.find((item) => item.id === id)?.last_modified ?? 0;
  }, { id, title });
}

async function setCell(page, text, row = 0, column = 0) {
  return page.frameLocator("#frame").locator("#grid").evaluate(
    (_, [r, c, value]) => window.opencalcEditor.wasmApi().session_set_cell(0, r, c, value),
    [row, column, text],
  );
}

async function gridGeometry(page) {
  return page.frameLocator("#frame").locator("#grid").evaluate(
    () => window.opencalcEditor.geometrySnapshotForTest(),
  );
}

async function colWidth(page, c) {
  return page.frameLocator("#frame").locator("#grid").evaluate(
    (_, c) => window.opencalcEditor.wasmApi().session_col_width(0, c), c,
  );
}

async function rowHeight(page, r) {
  return page.frameLocator("#frame").locator("#grid").evaluate(
    (_, r) => window.opencalcEditor.wasmApi().session_row_height(0, r), r,
  );
}

async function createShare(page, id, role = "edit") {
  return page.evaluate(async ({ id, role }) => {
    const response = await fetch(`/api/documents/${encodeURIComponent(id)}/share`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ role }),
    });
    if (!response.ok) throw new Error(`share failed: ${response.status}`);
    return response.json();
  }, { id, role });
}

test("owner login opens a private home and recent search stays inside the viewport", async ({ page }, testInfo) => {
  await loginOwner(page);
  const existing = await page.evaluate(async () => (await (await fetch("/api/documents?limit=10")).json()));
  if (existing.total === 0) {
    await expect(page.getByText("Chưa có bảng tính nào.")).toBeVisible();
    await expect(page.locator("#more")).toBeHidden();
  } else await expect(page.locator("#recent a").first()).toBeVisible();
  await expect(page.getByRole("button", { name: "Bảng tính mới" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Tìm bảng tính" })).toHaveCount(0);
  await expect(page.locator("#recent-heading")).toHaveClass(/visually-hidden/);
  await expect(page.locator("#query")).toBeVisible();
  const hierarchy = await page.evaluate(() => {
    const actions = document.querySelector(".actions");
    const query = document.querySelector("#query");
    const recent = document.querySelector("#recent");
    return !!(actions.compareDocumentPosition(query) & Node.DOCUMENT_POSITION_FOLLOWING)
      && !!(query.compareDocumentPosition(recent) & Node.DOCUMENT_POSITION_FOLLOWING);
  });
  expect(hierarchy).toBe(true);
  await page.locator("#query").focus();
  await page.keyboard.press("Shift+Tab");
  await page.keyboard.press("Tab");
  const searchStyle = await page.locator("#query").evaluate((input) => ({
    border: getComputedStyle(input).borderWidth,
    outline: getComputedStyle(input).outlineStyle,
    boxShadow: getComputedStyle(input).boxShadow,
    keyboardFocus: input.matches(":focus-visible"),
  }));
  expect(searchStyle.border).toBe("0px");
  expect(searchStyle.outline).toBe("none");
  expect(searchStyle.boxShadow).toBe("none");
  expect(searchStyle.keyboardFocus).toBe(true);
  const chrome = await page.evaluate(() => {
    const header = document.querySelector("header").getBoundingClientRect();
    const locale = document.querySelector("#locale").getBoundingClientRect();
    return {
      newBackground: getComputedStyle(document.querySelector("#new")).backgroundColor,
      localeRightGap: Math.abs(header.right - locale.right),
    };
  });
  expect(chrome.newBackground, "new-sheet button starts with no fill").toBe("rgba(0, 0, 0, 0)");
  expect(chrome.localeRightGap, "locale toggle hugs the right edge").toBeLessThanOrEqual(1);
  await page.locator("#new").hover();
  expect(await page.locator("#new").evaluate((el) => getComputedStyle(el).backgroundColor))
    .toBe("rgb(243, 243, 243)");
  await expect(page.getByText("Reading this to decide whether to integrate?"))
    .toHaveCount(0);

  await page.setViewportSize({ width: 1280, height: 800 });
  await page.screenshot({ path: testInfo.outputPath("sheet-home-owner-desktop.png") });
  await page.setViewportSize({ width: 375, height: 812 });
  await page.screenshot({ path: testInfo.outputPath("sheet-home-owner-mobile.png") });
  for (const width of [320, 375, 768, 1440]) {
    await page.setViewportSize({ width, height: 812 });
    const dimensions = await page.evaluate(() => ({
      body: document.body.scrollWidth,
      root: document.documentElement.scrollWidth,
      client: document.documentElement.clientWidth,
    }));
    expect(dimensions.body, `body overflow at ${width}px`).toBeLessThanOrEqual(width);
    expect(dimensions.root, `document overflow at ${width}px`).toBeLessThanOrEqual(width);
    expect(dimensions.client).toBe(width);
  }

  const document = await createDocument(page, "Budget.xlsx");
  const vietnamese = await createDocument(page, "Giá Gói PHCN Mới T9.xlsx");
  await page.goto(`${HOST}/`);
  await expect(page.getByRole("link", { name: /Budget\.xlsx/ })).toBeVisible();
  await page.locator("#query").fill("gia goi phcm moi t9");
  await expect(page.getByRole("link", { name: /Giá Gói PHCN Mới T9\.xlsx/ })).toBeVisible();
  await expect(page.locator("#recent a")).toHaveCount(1);
  await expect(page.locator("#message")).toHaveText("");
  await page.locator("#query").fill("phxnm t9");
  await expect(page.getByText("Không tìm thấy bảng tính phù hợp.")).toBeVisible();
  expect(document.id).toBeTruthy();
  expect(vietnamese.id).toBeTruthy();
});

test("owner renames inline; guest sees no rename affordance and cannot rename via API", async ({
  page,
  browser,
}) => {
  await loginOwner(page);
  const document = await createDocument(page, "Before.xlsx");
  await openDocument(page, document.open);

  await page.locator("#title").focus();
  await page.keyboard.press("Enter");
  await expect(page.locator("#rename-input")).toBeFocused();
  expect(await page.locator("#rename-input").evaluate((el) => getComputedStyle(el).borderBottomWidth))
    .toBe("0px"); // owner UAT: no underline while renaming
  await page.locator("#rename-input").fill("Renamed.xlsx");
  await page.keyboard.press("Enter");
  await expect(page.locator("#title")).toHaveText("Renamed.xlsx");
  const recent = await page.evaluate(async ({ id, title }) => {
    const response = await fetch(`/api/documents?q=${encodeURIComponent(title)}&limit=50`);
    const result = await response.json();
    return result.documents.find((item) => item.id === id)?.title;
  }, { id: document.id, title: "Renamed.xlsx" });
  expect(recent).toBe("Renamed.xlsx");

  await page.locator("#title").click();
  await page.locator("#rename-input").fill("Do not keep.xlsx");
  await page.keyboard.press("Escape");
  await expect(page.locator("#title")).toHaveText("Renamed.xlsx");

  const grant = await createShare(page, document.id, "view");
  const guestContext = await browser.newContext();
  try {
    const guest = await guestContext.newPage();
    await openDocument(guest, `/share#t=${grant.token}`);
    await expect(guest.locator("#title")).not.toHaveAttribute("role", "button");
    await expect(guest.locator("#rename-input")).toHaveCount(0);
    const status = await guest.evaluate(async (id) => (await fetch(`/api/documents/${id}/rename`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ title: "forbidden.xlsx" }),
    })).status, document.id);
    expect(status).toBe(401);
  } finally {
    await guestContext.close();
  }
});

test("host dialogs dismiss on the backdrop, not when their content is clicked", async ({ page }) => {
  await loginOwner(page);
  const document = await createDocument(page, "Dialogs.xlsx");
  await openDocument(page, document.open);

  for (const [trigger, dialog] of [["#more", "#morebox"], ["#profile", "#profilebox"], ["#share", "#sharebox"]]) {
    await page.locator(trigger).click();
    await expect(page.locator(dialog)).toBeVisible();
    const box = await page.locator(dialog).boundingBox();
    await page.mouse.click(box.x + 4, box.y + 4);
    await expect(page.locator(dialog)).toBeVisible();
    await page.mouse.click(4, 4);
    await expect(page.locator(dialog)).toBeHidden();
    await expect(page.locator(trigger)).toBeFocused();
  }
  // Owner UAT round 4: the profile field is a plain line — no fill, no
  // underline — and Save is a quiet text button like Close.
  await page.locator("#profile").click();
  await expect(page.locator("#profilebox")).toBeVisible();
  const nameInput = page.locator("#myname");
  expect(await nameInput.evaluate((el) => getComputedStyle(el).borderBottomWidth)).toBe("0px");
  expect(await nameInput.evaluate((el) => getComputedStyle(el).backgroundColor)).toBe("rgba(0, 0, 0, 0)");
  await expect(page.locator("#profile-save")).toHaveText("Lưu");
  expect(await page.locator("#profile-save").evaluate((el) => getComputedStyle(el).backgroundColor))
    .toBe("rgba(0, 0, 0, 0)");
  await page.locator("#profilebox").evaluate((dialog) => dialog.close());
});

test("an acknowledged collaborative edit reloads without a leave prompt; pending edits remain guarded", async ({ page }) => {
  await loginOwner(page);
  const sheet = await createDocument(page, "Reload-safe.xlsx");
  await openDocument(page, sheet.open);
  const previousModified = await lastModified(page, sheet.id, "Reload-safe.xlsx");

  await setCell(page, "persisted before reload");
  await expect.poll(() => page.frameLocator("#frame").locator("#grid").evaluate(
    () => window.opencalcEditor.wasmApi().collab_unacknowledged(),
  )).toBe(false);
  await expect.poll(() => lastModified(page, sheet.id, "Reload-safe.xlsx"), { timeout: 15_000 }).toBeGreaterThan(previousModified);
  expect(await page.frameLocator("#frame").locator("html").evaluate(
    () => window.opencalcEditor.shouldWarnBeforeUnload(),
  )).toBe(false);

  const dialogs = [];
  page.on("dialog", async (dialog) => {
    dialogs.push(dialog.type());
    await dialog.dismiss();
  });
  await page.reload();
  await page.waitForFunction(() => {
    const frame = document.querySelector("#frame");
    return typeof frame?.contentWindow?.opencalcEditor?.wasmApi === "function";
  });
  await expect(page.frameLocator("#frame").locator("#grid")).toBeVisible();
  await expect.poll(() => readCell(page)).toBe("persisted before reload");
  expect(dialogs).toEqual([]);

  await page.frameLocator("#frame").locator("html").evaluate(() => window.opencalcEditor.stopCollaborating());
  await setCell(page, "still pending locally");
  expect(await page.frameLocator("#frame").locator("html").evaluate(
    () => window.opencalcEditor.shouldWarnBeforeUnload(),
  )).toBe(true);
});

test("double-clicking a boundary fits every selected column, not just the grabbed one", async ({
  page,
}) => {
  await loginOwner(page);
  const document = await createDocument(page, "Autofit.xlsx");
  await openDocument(page, document.open);
  await expect(page.frameLocator("#frame").locator("#grid")).toBeVisible();

  // Column A carries far more text than its default width holds; column B is
  // short, so a fit changes it too, in the other direction.
  await setCell(page, "wwwwwwwwwwwwwwwwwwwwwwwwwwwwww", 0, 0);
  await setCell(page, "ab", 0, 1);

  const grid = page.frameLocator("#frame").locator("#grid");
  const geo = await grid.evaluate(() => window.opencalcEditor.geometrySnapshotForTest());
  const rect = await grid.boundingBox();
  const zoom = geo.zoom || 1;
  // geo.colX/rowY are canvas-space and already include the header band; the
  // handler converts screen px back to this space by dividing the zoom.
  const headerY = rect.y + (geo.HH / 2) * zoom;
  const colCenter = (c) => rect.x + ((geo.colX[c] + geo.colW[c] / 2) * zoom);
  // The right edge of column `c`, a pixel inside the grab band.
  const boundaryRightOf = (c) => rect.x + ((geo.colX[c] + geo.colW[c]) * zoom) + 1;

  const before = { a: await colWidth(page, 0), b: await colWidth(page, 1) };

  // Select the whole columns A and B, then grab the boundary on B's right —
  // exactly the owner gesture that used to fit only the grabbed track.
  await page.mouse.click(colCenter(0), headerY);
  await page.keyboard.down("Shift");
  await page.mouse.click(colCenter(1), headerY);
  await page.keyboard.up("Shift");
  await page.mouse.dblclick(boundaryRightOf(1), headerY);

  const after = { a: await colWidth(page, 0), b: await colWidth(page, 1) };
  expect(after.a, "column A (wide text) is refitted with the selection").not.toBe(before.a);
  expect(after.b, "column B (short text) is refitted too, not skipped").not.toBe(before.b);
});

test("double-clicking a row boundary fits every selected row, not just the grabbed one", async ({
  page,
}) => {
  await loginOwner(page);
  const document = await createDocument(page, "Autofit rows.xlsx");
  await openDocument(page, document.open);
  await expect(page.frameLocator("#frame").locator("#grid")).toBeVisible();

  // Two rows with wrapped text in a narrow column: fitting changes both.
  // Create both values first, then apply wrap to their range as one fixture step.
  await setCell(page, "line ".repeat(6).trim(), 1, 3);
  await setCell(page, "line ".repeat(6).trim(), 2, 3);
  await page.frameLocator("#frame").locator("#grid").evaluate(() =>
    window.opencalcEditor.wasmApi().session_set_text_overflow(0, 1, 3, 2, 3, "wrap"),
  );

  const grid = page.frameLocator("#frame").locator("#grid");
  const refreshGeo = async () => {
    // The canvas lives in an iframe. Playwright page-mouse coordinates are
    // top-level, while getBoundingClientRect inside the frame is frame-local;
    // keep both explicitly so row-header hits don't drift by the iframe offset.
    for (let i = 0; i < 20; i++) {
      const { geo, rect } = await grid.evaluate(() => {
        const canvas = document.getElementById("grid");
        const r = canvas.getBoundingClientRect();
        return {
          geo: window.opencalcEditor.geometrySnapshotForTest(),
          rect: { x: r.left, y: r.top, width: r.width, height: r.height },
        };
      });
      const frame = await page.locator("#frame").boundingBox();
      if (frame && rect.width > 3 && geo.rowH.length > 3)
        return { geo, rect, frame, zoom: geo.zoom || 1 };
      await page.waitForTimeout(250);
    }
    throw new Error("grid geometry never settled");
  };
  // Wrapped rows auto-grow on the first draw, so the geometry must be read
  // right before each pointer action — a snapshot taken earlier points at
  // rows that have since moved.
  const rowHeaderX = async () => {
    const { geo, rect, frame, zoom } = await refreshGeo();
    return frame.x + rect.x + (geo.HW / 2) * zoom;
  };
  const rowCenter = async (r) => {
    const { geo, rect, frame, zoom } = await refreshGeo();
    return frame.y + rect.y + ((geo.rowY[r] + geo.rowH[r] / 2) * zoom);
  };
  const before = { r1: await rowHeight(page, 1), r2: await rowHeight(page, 2) };

  // Drag across the row headers: row 1 -> row 3 selects both rows.
  await page.mouse.move(await rowHeaderX(), await rowCenter(1));
  await page.mouse.down();
  await page.mouse.move(await rowHeaderX(), await rowCenter(2), { steps: 6 });
  await page.mouse.up();
  const sel = await grid.evaluate(() => window.opencalcEditor.effectiveRange());
  expect(sel).toEqual({ r0: 1, c0: 0, r1: 2, c1: 3 });

  // Dispatch within the iframe's own viewport coordinate space. The grid's
  // geometry and canvas rect are read atomically so auto-grown rows cannot
  // make the test click a stale/hidden boundary.
  const dblClickResult = await grid.evaluate(() => {
    const canvas = document.getElementById("grid");
    const rect = canvas.getBoundingClientRect();
    const geo = window.opencalcEditor.geometrySnapshotForTest();
    const zoom = geo.zoom || 1;
    const x = rect.left + (geo.HW / 2) * zoom;
    const y = rect.top + (geo.rowY[2] + geo.rowH[2] + 1) * zoom;
    const hit = window.opencalcEditor.boundaryAtForTest(
      (x - rect.left) / zoom,
      (y - rect.top) / zoom,
    );
    canvas.dispatchEvent(new MouseEvent("dblclick", {
      clientX: x,
      clientY: y,
      bubbles: true,
      cancelable: true,
    }));
    return { hit, selectionKind: geo.selectionKind };
  });
  expect(dblClickResult).toEqual({ hit: { axis: "row", index: 2 }, selectionKind: "rows" });

  const after = { r1: await rowHeight(page, 1), r2: await rowHeight(page, 2) };
  expect(after.r1, "row 2 (wrapped text) is refitted with the selection").not.toBe(before.r1);
  expect(after.r2, "row 3 (wrapped text) is refitted too, not skipped").not.toBe(before.r2);
});

test("an edit share link opens only its document, co-edits, and revoke blocks a new exchange", async ({
  page,
  browser,
}, testInfo) => {
  await loginOwner(page);
  const first = await createDocument(page, "Shared.xlsx");
  const other = await createDocument(page, "Private.xlsx");
  await openDocument(page, first.open);
  await expect(page.locator("#save-state")).toHaveCount(0);
  // Owner UAT 2026-11-23: the app icon before the title is the way back to
  // the home list; presence circles live once, in the editor roster, and the
  // profile circle and Share start unfilled like More.
  const homeLink = page.locator("header .home");
  await expect(homeLink).toHaveAttribute("href", "/");
  await expect(homeLink.locator("img")).toBeVisible();
  await expect(page.locator("#who")).toHaveCount(0);
  const headerFills = await page.evaluate(() => ({
    profile: getComputedStyle(document.getElementById("profile")).backgroundColor,
    share: getComputedStyle(document.getElementById("share")).backgroundColor,
  }));
  expect(headerFills.profile).toBe("rgba(0, 0, 0, 0)");
  expect(headerFills.share).toBe("rgba(0, 0, 0, 0)");
  await page.locator("#share").hover();
  expect(await page.locator("#share").evaluate((el) => getComputedStyle(el).backgroundColor))
    .toBe("rgb(243, 243, 243)");
  await expect(page.frameLocator("#frame").locator("#presence")).toBeHidden();
  await expect(page.frameLocator("#frame").locator("#bottom-status")).toBeHidden();
  const chrome = await page.frameLocator("#frame").locator("html").evaluate((root) => {
    const style = getComputedStyle(root);
    return {
      accent: style.getPropertyValue("--oc-accent-color").trim(),
      surface: style.getPropertyValue("--oc-surface-color").trim(),
      selection: style.getPropertyValue("--oc-selection-color").trim(),
    };
  });
  expect(chrome.accent).toBe("#111111");
  expect(chrome.surface).toBe("#ffffff");
  expect(chrome.selection).toContain("17, 17, 17");
  const paletteModes = await page.frameLocator("#frame").locator("html").evaluate((root) => {
    const editor = window.opencalcEditor;
    const previous = editor.currentTheme();
    editor.applyTheme("light");
    const light = getComputedStyle(root).getPropertyValue("--oc-accent-color").trim();
    editor.applyTheme("dark");
    const dark = getComputedStyle(root).getPropertyValue("--oc-accent-color").trim();
    editor.applyTheme(previous);
    return { light, dark };
  });
  expect(paletteModes.light).toBe("#111111");
  expect(paletteModes.dark).toBe("#f2f2f2");
  await page.screenshot({ path: testInfo.outputPath("sheet-owner-document-desktop.png") });
  for (const width of [320, 375, 768, 1280, 1440]) {
    await page.setViewportSize({ width, height: 812 });
    const dimensions = await page.evaluate(() => ({
      body: document.body.scrollWidth,
      root: document.documentElement.scrollWidth,
      client: document.documentElement.clientWidth,
    }));
    expect(dimensions.body, `owner document overflow at ${width}px`).toBeLessThanOrEqual(width);
    expect(dimensions.root, `owner document overflow at ${width}px`).toBeLessThanOrEqual(width);
    expect(dimensions.client).toBe(width);
    if (width === 375) await page.screenshot({ path: testInfo.outputPath("sheet-owner-document-mobile.png") });
  }
  await page.setViewportSize({ width: 1280, height: 800 });
  for (const selector of ["#profile", "#share", "#more"]) {
    const box = await page.locator(selector).boundingBox();
    expect(box?.height, `${selector} is below the touch target`).toBeGreaterThanOrEqual(44);
  }
  await expect(page.locator("#status")).toBeEmpty({ timeout: 4_000 });
  await expect(page.locator("#download")).toHaveCount(0); // owner download lives under More
  await page.locator("#more").focus();
  await page.keyboard.press("Enter");
  await expect(page.locator("#morebox")).toBeVisible();
  await expect(page.locator("#owner-download")).toBeVisible();
  await expect(page.locator("#history")).toBeVisible();
  await page.screenshot({ path: testInfo.outputPath("sheet-more-options.png") });
  const localeBox = await page.locator("#locale").boundingBox();
  expect(localeBox?.height).toBeGreaterThanOrEqual(44);
  await page.keyboard.press("Escape");
  await expect(page.locator("#more")).toBeFocused();

  await page.locator("#share").click();
  await expect(page.locator("#sharebox")).toBeVisible();
  // Bearer-link disclosure restored for the public deployment (docs/104 SHEET-09).
  const warning = page.locator("#share-warning");
  await expect(warning).toBeVisible();
  await expect(warning).toContainText("Bất kỳ ai có liên kết");
  // The dialog learns the guest base from this endpoint before minting; with
  // no OPENCALC_SHARE_BASE_URL configured the shape is still the contract.
  // Fetch in the page context: /api/* lives on the origin server, not the
  // static-assets webServer Playwright uses as context baseURL.
  const cfg = await page.evaluate(async () => {
    const r = await fetch("/api/share-config");
    return { status: r.status, body: await r.json() };
  });
  expect(cfg.status).toBe(200);
  expect(Object.keys(cfg.body)).toContain("shareBaseUrl");
  const link = (await page.locator("#link").textContent()).trim();
  const copyButton = page.locator("#copy");
  expect(await copyButton.evaluate((el) => getComputedStyle(el).backgroundColor)).toBe("rgba(0, 0, 0, 0)");
  const copyBefore = await copyButton.boundingBox();
  await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
  await copyButton.click();
  await expect(copyButton).toHaveText("Đã sao chép");
  const copyAfter = await copyButton.boundingBox();
  expect(copyAfter?.width).toBe(copyBefore?.width);
  expect(copyAfter?.height).toBe(copyBefore?.height);
  await page.screenshot({ path: testInfo.outputPath("sheet-share-dialog-copied.png") });
  await page.evaluate(() => {
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: undefined });
    // The tailnet serves plain HTTP, so the async clipboard API is absent AND
    // the page is not a secure context — reproduce both, not just the first.
    Object.defineProperty(window, "isSecureContext", { configurable: true, value: false });
  });
  await copyButton.click();
  await expect(copyButton).toHaveText("Đã sao chép");
  await page.evaluate(() => { delete navigator.clipboard; delete window.isSecureContext; });
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(link);
  expect(new URL(link).search).toBe("");
  expect(new URL(link).hash).toMatch(/^#t=[a-f0-9]{32,}$/);

  const guestContextA = await browser.newContext();
  const guestContextB = await browser.newContext();
  try {
    const guestA = await guestContextA.newPage();
    const guestB = await guestContextB.newPage();
    await openDocument(guestA, link.replace(HOST, "").replace(/^/, ""));
    await openDocument(guestB, link.replace(HOST, "").replace(/^/, ""));

    for (const width of [320, 375, 768, 1280, 1440]) {
      await guestA.setViewportSize({ width, height: 812 });
      const dimensions = await guestA.evaluate(() => ({
        body: document.body.scrollWidth,
        root: document.documentElement.scrollWidth,
        client: document.documentElement.clientWidth,
      }));
      expect(dimensions.body, `guest body overflow at ${width}px`).toBeLessThanOrEqual(width);
      expect(dimensions.root, `guest document overflow at ${width}px`).toBeLessThanOrEqual(width);
      expect(dimensions.client).toBe(width);
      if (width === 375) await guestA.screenshot({ path: testInfo.outputPath("sheet-guest-edit-mobile.png") });
    }

    await setCell(guestA, "shared edit from guest");
    await expect.poll(() => readCell(guestB)).toBe("shared edit from guest");
    await page.screenshot({ path: testInfo.outputPath("sheet-owner-document.png") });
    await guestA.screenshot({ path: testInfo.outputPath("sheet-guest-edit.png") });

    const direct = await guestA.goto(`${HOST}${other.open}`);
    expect(direct?.status()).toBe(403);
    await expect(guestA.getByText(/Liên kết không hợp lệ hoặc đã bị thu hồi/)).toBeVisible();

    await page.locator("#revoke").click();
    await expect(page.locator("#share-note")).toContainText("Đã thu hồi");
    const afterRevoke = await guestContextB.newPage();
    const denied = await afterRevoke.goto(link);
    expect(denied?.status()).toBe(200); // static bootstrap; grant exchange fails in-page
    await expect(afterRevoke.getByText(/Liên kết không hợp lệ hoặc đã bị thu hồi/)).toBeVisible();
  } finally {
    await guestContextA.close();
    await guestContextB.close();
  }
});

test("a view grant has no owner/download controls and cannot download the workbook", async ({
  page,
  browser,
}, testInfo) => {
  await loginOwner(page);
  const document = await createDocument(page, "View only.xlsx");
  await openDocument(page, document.open);
  const grant = await createShare(page, document.id, "view");
  const link = `${HOST}/share#t=${grant.token}`;
  const viewContext = await browser.newContext();
  try {
    const guest = await viewContext.newPage();
    await openDocument(guest, link.replace(HOST, ""));
    await expect(guest.locator("#share")).toHaveCount(0);
    await expect(guest.locator("#download")).toHaveCount(0);
    await expect(guest.locator("#history")).toHaveCount(0);
    await expect(guest.locator("#more")).toBeVisible();
    await guest.locator("#more").click();
    await expect(guest.locator("#locale")).toBeVisible();
    await expect(guest.locator("#history")).toHaveCount(0);
    await guest.locator("#more-close").click();
    await expect(guest.locator("#more")).toBeVisible();
    await guest.locator("#more").click();
    await expect(guest.locator("#locale")).toBeVisible();
    await expect(guest.locator("#history")).toHaveCount(0);
    await guest.locator("#more-close").click();
    const session = await guest.evaluate(async (id) => {
      const response = await fetch(`/api/documents/${id}/session`);
      return { status: response.status, body: await response.json() };
    }, document.id);
    expect(session.status).toBe(200);
    expect(session.body.role).toBe("view");
    expect(session.body.editable).toBe(false);

    const download = await guest.evaluate(async (id) =>
      (await fetch(`/api/documents/${id}/download`)).status,
    document.id);
    expect(download).toBe(401);
    await guest.screenshot({ path: testInfo.outputPath("sheet-guest-view.png") });
  } finally {
    await viewContext.close();
  }
});

test("owner deletes a workbook from home after an explicit confirm", async ({ page }) => {
  await loginOwner(page);
  const { id } = await createDocument(page, "delete-me.xlsx");
  await page.goto(`${HOST}/`);
  const row = page.locator(`#recent [data-id='${id}']`);
  await expect(row).toBeVisible();
  const trash = row.locator(".sheet-delete");
  const dialog = page.locator("#confirm-delete");

  // Cancel walks away, workbook untouched.
  await trash.click();
  await expect(dialog).toBeVisible();
  await expect(dialog).toContainText("delete-me.xlsx");
  await page.locator("#confirm-delete-cancel").click();
  await expect(dialog).toBeHidden();
  await expect(row).toBeVisible();

  // Confirm removes the row and the workbook from the list.
  await trash.click();
  await expect(dialog).toBeVisible();
  await page.locator("#confirm-delete-ok").click();
  await expect(row).toHaveCount(0);
  await expect(page.locator("#message")).toContainText("Đã xoá bảng tính.");
  const remaining = await page.evaluate(async (documentId) => {
    const response = await fetch("/api/documents?q=delete-me&limit=50");
    const result = await response.json();
    return result.documents.some((doc) => doc.id === documentId);
  }, id);
  expect(remaining, "a confirmed delete must remove the workbook from the list").toBe(false);
});
