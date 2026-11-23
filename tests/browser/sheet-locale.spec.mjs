// Locale and identity coverage for Sheet's host + embedded editor.
// The app stores locale per browser; workbooks/formulas/command ids stay stable.

import { expect, test } from "@playwright/test";

const HOST_PORT = Number(process.env.OPENCALC_HOST_PORT ?? 8127);
const HOST = `http://127.0.0.1:${HOST_PORT}`;
const OWNER_SECRET = "browser-smoke-owner-secret";

async function loginOwner(page) {
  await page.goto(`${HOST}/`);
  await page.getByLabel("Mã truy cập").fill(OWNER_SECRET);
  await page.getByRole("button", { name: "Mở workspace" }).click();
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
  await page.waitForFunction(() => {
    const frame = document.querySelector("#frame");
    return typeof frame?.contentWindow?.opencalcEditor?.wasmApi === "function";
  });
  await expect(page.frameLocator("#frame").locator("#grid")).toBeVisible();
  await expect.poll(() => page.locator("#status").textContent()).toMatch(/connected|live|Đã kết nối/i);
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

test("owner locale defaults to Vietnamese, switches to English and persists per browser", async ({ page }) => {
  await page.goto(`${HOST}/`);
  await expect(page.locator("#owner-login")).toBeVisible();
  await expect(page.locator("html")).toHaveAttribute("lang", "vi");
  await expect(page.getByRole("button", { name: "Chuyển sang tiếng Anh" })).toBeVisible();

  await page.getByLabel("Mã truy cập").fill(OWNER_SECRET);
  await page.getByRole("button", { name: "Mở workspace" }).click();
  await expect(page.locator("#query")).toBeVisible();
  expect(await page.locator(".mark").evaluate((image) => image.complete && image.naturalWidth > 0)).toBe(true);
  await expect(page).toHaveTitle("Sheet");

  await expect(page.locator("#query")).toHaveAttribute("placeholder", "Tìm bảng tính…");
  await page.locator("#locale").click();
  await expect(page.locator("html")).toHaveAttribute("lang", "en-US");
  await expect(page.locator("#query")).toHaveAttribute("placeholder", "Search sheets…");
  await expect(page.locator("#locale")).toHaveText("VI");
  await page.reload();
  await expect(page.locator("html")).toHaveAttribute("lang", "en-US");
  await expect(page.locator("#query")).toHaveAttribute("placeholder", "Search sheets…");
});

test("editor catalog covers stable commands, ribbon surfaces and keeps Excel formulas unchanged", async ({ page }, testInfo) => {
  page.on("console", (message) => {
    if (message.type() === "error") console.log(`[editor console] ${message.text()} @ ${JSON.stringify(message.location())}`);
  });
  page.on("pageerror", (error) => console.log(`[editor pageerror] ${error.stack || error.message}`));
  await page.addInitScript(() => window.addEventListener("error", (event) => {
    console.log(`[window error] ${event.message} @ ${event.filename}:${event.lineno}:${event.colno}`);
  }));
  await page.goto(`${HOST.replace(`:${HOST_PORT}`, `:${Number(process.env.OPENCALC_SMOKE_PORT ?? 8123)}`)}/editor.html?locale=vi&brand=Sheet`);
  const moduleErrors = await page.evaluate(async () => {
    const names = performance.getEntriesByType("resource").map((entry) => entry.name)
      .filter((name) => /\.js(?:\?|$)/.test(name));
    const errors = [];
    for (const url of names) {
      try { await import(url); }
      catch (error) { errors.push({ url, message: error.message, stack: error.stack }); }
    }
    return errors;
  });
  if (moduleErrors.length) console.log(`[module errors] ${JSON.stringify(moduleErrors)}`);
  await expect(page.locator("#tb-status")).toHaveAttribute("data-engine", /^\d/, { timeout: 30_000 });
  await expect(page.locator("html")).toHaveAttribute("lang", "vi");
  await expect(page).toHaveTitle("Sheet");

  const coverage = await page.evaluate(() => window.opencalcEditor.catalogCoverage());
  expect(coverage.missingCommands).toEqual([]);
  expect(coverage.missingTabs).toEqual([]);
  expect(coverage.missingGroups).toEqual([]);
  expect(coverage.missingFiles).toEqual([]);
  expect(coverage.missingTips).toEqual([]);
  expect(coverage.missingMessages).toEqual([]);
  expect(coverage.missingUiCopy).toEqual([]);
  expect(coverage.commands).toBeGreaterThan(200);

  await expect(page.locator("#rb-tab-home")).toHaveText("Trang đầu");
  await expect(page.locator(".rb-cap-text").first()).toHaveText("Bộ nhớ tạm");
  await expect(page.locator('[data-cmd="toolbar.bold"]')).toHaveAttribute("aria-label", /Đậm/);
  expect(await page.locator('[data-cmd="toolbar.bold"]').evaluate((node) => node.dataset.tipTitle)).toMatch(/Đậm/);
  await page.evaluate(() => window.opencalcEditor.runCommand("format.format-cells"));
  await expect(page.locator("#oc-modal-title")).toHaveText("Định dạng ô");
  await expect(page.locator(".fc-tab").first()).toHaveText("Số");
  await page.getByRole("button", { name: "Hủy" }).click();
  await page.screenshot({ path: testInfo.outputPath("sheet-editor-vi.png") });

  const englishCommandIds = await page.evaluate(() => window.opencalcEditor.listCommands());
  await page.locator("#locale-select").selectOption("en-US");
  await expect(page.locator("html")).toHaveAttribute("lang", "en-US");
  await expect(page.locator("#rb-tab-home")).toHaveText("Home");
  await expect(page.locator(".rb-cap-text").first()).toHaveText("Clipboard");
  await expect(page.locator('[data-cmd="toolbar.bold"]')).toHaveAttribute("aria-label", /Bold/);
  await page.evaluate(() => window.opencalcEditor.runCommand("format.format-cells"));
  await expect(page.locator("#oc-modal-title")).toHaveText("Format Cells");
  await expect(page.locator(".fc-tab").first()).toHaveText("Number");
  await page.getByRole("button", { name: "Cancel" }).click();
  expect(await page.evaluate(() => window.opencalcEditor.listCommands())).toEqual(englishCommandIds);

  const workbook = await page.evaluate(() => {
    const api = window.opencalcEditor.wasmApi();
    api.session_set_cell(0, 0, 0, "10");
    api.session_set_cell(0, 1, 0, "5");
    api.session_set_cell(0, 0, 1, "=SUM(A1:A2)");
    return {
      formula: api.session_cell_input(0, 0, 1),
      total: api.session_evaluate(0, "SUM(A1:A2)"),
    };
  });
  expect(workbook.formula).toBe("=SUM(A1:A2)");
  expect(workbook.total).toBe("15");
  await page.evaluate(() => {
    const commandId = window.opencalcEditor.listCommands().find((id) => id.startsWith("help.about"));
    if (!commandId) throw new Error("About command is missing from listCommands()");
    window.opencalcEditor.runCommand(commandId);
  });
  await expect(page.locator("#oc-modal-title")).toHaveText("About Sheet");
  await page.keyboard.press("Escape");
  await page.screenshot({ path: testInfo.outputPath("sheet-editor-en.png") });
});

test("a guest changes only their document-shell locale and keeps role controls", async ({ page, browser }, testInfo) => {
  await loginOwner(page);
  const document = await createDocument(page, "Language.xlsx");
  await openDocument(page, document.open);
  await expect(page.locator("header > #locale")).toHaveCount(0);
  await page.locator("#more").click();
  await expect(page.locator("#morebox")).toBeVisible();
  await expect(page.locator("#locale")).toHaveText("EN");
  await page.locator("#more-close").click();
  await page.locator("#share").click();
  await expect(page.locator("#share-title")).toHaveText("Chia sẻ bảng tính");
  // Bearer-link disclosure renders in both locales (SHEET-10/11).
  await expect(page.locator("#share-warning")).toContainText("Bất kỳ ai có liên kết");
  await page.locator("#close").click();
  const grant = await createShare(page, document.id, "edit");

  const guestContext = await browser.newContext();
  try {
    const guest = await guestContext.newPage();
    await openDocument(guest, `/share#t=${grant.token}`);
    await expect(guest.locator("header > #locale")).toHaveCount(0);
    await guest.locator("#more").click();
    await expect(guest.locator("#morebox")).toBeVisible();
    await expect(guest.locator("#locale")).toHaveText("EN");
    await guest.setViewportSize({ width: 375, height: 812 });
    await guest.screenshot({ path: testInfo.outputPath("sheet-guest-more-language-mobile.png") });
    const dimensions = await guest.evaluate(() => ({
      body: document.body.scrollWidth,
      root: document.documentElement.scrollWidth,
      client: document.documentElement.clientWidth,
    }));
    expect(dimensions.body).toBeLessThanOrEqual(375);
    expect(dimensions.root).toBeLessThanOrEqual(375);
    expect(dimensions.client).toBe(375);
    expect(await page.locator("html").getAttribute("lang")).toBe("vi");

    await guest.locator("#locale").click();
    await expect(guest.locator("html")).toHaveAttribute("lang", "en-US");
    await expect(guest.locator("#share")).toHaveCount(0);
    await expect(guest.locator("#download")).toBeVisible();
    expect((await guest.locator("#download").boundingBox())?.height).toBeGreaterThanOrEqual(44);
    await expect(guest.frameLocator("#frame").locator("html")).toHaveAttribute("lang", "en-US");
    expect(await page.locator("html").getAttribute("lang")).toBe("vi");

    await guest.locator("#locale").click();
    await expect(guest.locator("html")).toHaveAttribute("lang", "vi");
    await expect(guest.locator("#download")).toHaveText("Tải xuống");
    await guest.locator("#more-close").click();

    await guest.locator("#profile").focus();
    await guest.keyboard.press("Enter");
    await expect(guest.locator("#profilebox")).toBeVisible();
    await expect(guest.locator("#myname")).toBeFocused();
    await guest.screenshot({ path: testInfo.outputPath("sheet-guest-profile-mobile.png") });
    await guest.locator("#myname").fill("Guest Test");
    const profileInputStyle = await guest.locator("#myname").evaluate((input) => ({
      outline: getComputedStyle(input).outlineStyle,
      borders: ["borderTopWidth", "borderRightWidth", "borderBottomWidth", "borderLeftWidth"]
        .map((property) => getComputedStyle(input)[property]),
    }));
    expect(profileInputStyle.outline).toBe("none");
    expect(profileInputStyle.borders).toEqual(["0px", "0px", "0px", "0px"]);
    await guest.getByRole("button", { name: "Lưu" }).click();
    await expect(guest.locator("#profilebox")).toBeHidden();
    await expect(guest.locator("#profile")).toBeFocused();
  } finally {
    await guestContext.close();
  }
});
