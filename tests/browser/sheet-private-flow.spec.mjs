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
  await expect(page.getByRole("heading", { name: "Gần đây" })).toBeVisible();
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
  await expect.poll(() => page.locator("#status").textContent()).toMatch(/connected|live/i);
}

async function readCell(page, row = 0, column = 0) {
  return page.frameLocator("#frame").locator("#grid").evaluate(
    (_, [r, c]) => window.opencalcEditor.wasmApi().session_cell_input(0, r, c),
    [row, column],
  );
}

async function setCell(page, text, row = 0, column = 0) {
  return page.frameLocator("#frame").locator("#grid").evaluate(
    (_, [r, c, value]) => window.opencalcEditor.wasmApi().session_set_cell(0, r, c, value),
    [row, column, text],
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
  await expect(page.getByText("Chưa có bảng tính nào.")).toBeVisible();
  await expect(page.getByRole("button", { name: "Bảng tính mới" })).toBeVisible();
  await expect(page.getByText("Reading this to decide whether to integrate?"))
    .toHaveCount(0);

  await page.setViewportSize({ width: 1280, height: 800 });
  await page.screenshot({ path: testInfo.outputPath("sheet-home-owner-desktop.png") });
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
  await page.goto(`${HOST}/`);
  await expect(page.getByRole("link", { name: /Budget\.xlsx/ })).toBeVisible();
  await page.getByRole("button", { name: "Tìm bảng tính" }).click();
  await page.getByLabel("Tìm theo tên bảng tính").fill("budget");
  await page.getByRole("button", { name: "Tìm", exact: true }).click();
  await expect(page.getByRole("link", { name: /Budget\.xlsx/ })).toBeVisible();
  expect(document.id).toBeTruthy();
});

test("an edit share link opens only its document, co-edits, and revoke blocks a new exchange", async ({
  page,
  browser,
}, testInfo) => {
  await loginOwner(page);
  const first = await createDocument(page, "Shared.xlsx");
  const other = await createDocument(page, "Private.xlsx");
  await openDocument(page, first.open);

  await page.locator("#share").click();
  await expect(page.locator("#sharebox")).toBeVisible();
  const link = await page.locator("#link").inputValue();
  expect(new URL(link).search).toBe("");
  expect(new URL(link).hash).toMatch(/^#t=[a-f0-9]{32,}$/);

  const guestContextA = await browser.newContext();
  const guestContextB = await browser.newContext();
  try {
    const guestA = await guestContextA.newPage();
    const guestB = await guestContextB.newPage();
    await openDocument(guestA, link.replace(HOST, "").replace(/^/, ""));
    await openDocument(guestB, link.replace(HOST, "").replace(/^/, ""));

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
