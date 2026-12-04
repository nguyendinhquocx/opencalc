// Product UI catalog shared by the host shell and the embedded editor.
// Workbook text, formulas, command ids and protocol vocabulary are not translated.

export const SHEET_MESSAGES = Object.freeze({
  "en-US": Object.freeze({
    "brand.name": "Sheet",
    "locale.label": "Language",
    "locale.switch": "VI",
    "locale.switchTitle": "Switch to Vietnamese",
    "home.actions": "Sheet actions",
    "home.recent": "Recent Sheets",
    "home.search.label": "Search sheet names",
    "home.search.placeholder": "Search sheets…",
    "home.more": "Load more",
    "home.loading": "Loading…",
    "home.empty": "No sheets yet.",
    "home.noResults": "No matching sheets.",
    "home.loadError": "Could not load the list. Try again.",
    "home.retry": "Retry",
    "home.new": "New sheet",
    "home.open": "Open .xlsx file",
    "home.createLoading": "Creating sheet…",
    "home.createError": "Could not create the sheet. Try again.",
    "home.uploadLoading": "Opening file…",
    "home.uploadError": "Could not open this file. Check that it is an .xlsx spreadsheet and try again.",
    "home.sessionExpired": "Your owner session expired. Reload the page to sign in again.",
    "home.delete": "Delete sheet",
    "home.deleteConfirm": "Delete \"{name}\"? This cannot be undone.",
    "home.cancel": "Cancel",
    "home.deleteConfirmAction": "Delete",
    "home.deleted": "Sheet deleted.",
    "home.deleteError": "Could not delete the sheet. Try again.",
    "login.description": "Private workspace. Enter your access code to continue.",
    "login.secret": "Access code",
    "login.submit": "Open workspace",
    "login.invalid": "The access code is not correct.",
    "login.wait": "Too many attempts. Wait a few minutes, then try again.",
    "login.networkError": "Could not connect to the server. Try again.",
    "document.loading": "Opening…",
    "document.unavailable": "Unavailable",
    "document.openError": "Could not open this sheet (%{status}).",
    "document.serverError": "Could not reach the server.",
    "document.editorError": "The editor did not load.",
    "document.connecting": "Connecting…",
    "document.connected": "Connected",
    "document.opening": "Opening…",
    "document.reconnecting": "Reconnecting…",
    "document.name": "Display name",
    "document.namePlaceholder": "Your name",
    "document.renameButton": "Rename workbook",
    "document.renameLabel": "Workbook name",
    "document.renameError": "Could not rename this sheet. Try again.",
    "document.home": "Back to all sheets",
    "document.share": "Share",
    "document.download": "Download",
    "document.history": "History",
    "document.language": "Language",
    "document.profile": "Profile and display name",
    "document.more": "More",
    "profile.title": "Profile",
    "profile.close": "Close",
    "profile.save": "Save",
    "profile.saveError": "Could not save the display name. Try again.",
    "document.refused": "Connection refused",
    "document.stopped": "Disconnected",
    "document.denied": "This link is invalid or has been revoked. Ask the owner for a new link.",
    "share.title": "Share this sheet",
    "share.warning": "Anyone with this link can open this sheet with the granted role until you revoke or create a new link. Share it only with people you trust.",
    "share.opening": "Opening link…",
    "share.copyError": "Could not copy the link. Select it and copy it instead.",
    "share.copy": "Copy link",
    "share.copied": "Copied",
    "share.close": "Close",
    "share.rotate": "Create a new link",
    "share.rotated": "A new link is ready. The previous link no longer works.",
    "share.rotateError": "Could not create a new link. Try again.",
    "share.revoke": "Revoke link",
    "share.revoked": "Revoked. New connections are blocked; an open session ends when it disconnects.",
    "share.revokeError": "Could not revoke the link. Try again.",
    "share.createError": "Could not create a link. Try again.",
    "history.title": "Previous versions",
    "history.loading": "Loading…",
    "history.error": "Could not load history: %{error}",
    "history.empty": "No previous versions yet. A version is kept each time the sheet is saved.",
    "history.open": "Open",
    "history.restore": "Restore",
    "history.close": "Close",
    "history.restoring": "Restoring…",
    "history.restored": "Restored. Reload this page and ask other people with the sheet open to reload too.",
    "history.restoreError": "Could not restore: %{error}",
    "history.name": "Spreadsheet",
  }),
  "vi": Object.freeze({
    "brand.name": "Sheet",
    "locale.label": "Ngôn ngữ",
    "locale.switch": "EN",
    "locale.switchTitle": "Chuyển sang tiếng Anh",
    "home.actions": "Thao tác với bảng tính",
    "home.recent": "Gần đây",
    "home.search.label": "Tìm theo tên bảng tính",
    "home.search.placeholder": "Tìm bảng tính…",
    "home.more": "Tải thêm",
    "home.loading": "Đang tải…",
    "home.empty": "Chưa có bảng tính nào.",
    "home.noResults": "Không tìm thấy bảng tính phù hợp.",
    "home.loadError": "Không tải được danh sách. Thử lại.",
    "home.retry": "Tải lại",
    "home.new": "Bảng tính mới",
    "home.open": "Mở tệp .xlsx",
    "home.createLoading": "Đang tạo bảng tính…",
    "home.createError": "Không tạo được bảng tính. Thử lại.",
    "home.uploadLoading": "Đang mở tệp…",
    "home.uploadError": "Không mở được tệp. Kiểm tra đây là bảng tính .xlsx rồi thử lại.",
    "home.sessionExpired": "Phiên owner đã hết hạn. Tải lại trang để đăng nhập.",
    "home.delete": "Xoá bảng tính",
    "home.deleteConfirm": "Xoá \"{name}\"? Không thể hoàn tác.",
    "home.cancel": "Huỷ",
    "home.deleteConfirmAction": "Xoá",
    "home.deleted": "Đã xoá bảng tính.",
    "home.deleteError": "Không xoá được bảng tính. Thử lại.",
    "login.description": "Không gian làm việc riêng. Nhập mã truy cập để tiếp tục.",
    "login.secret": "Mã truy cập",
    "login.submit": "Mở workspace",
    "login.invalid": "Mã truy cập không đúng.",
    "login.wait": "Đã thử quá nhiều lần. Chờ ít phút rồi thử lại.",
    "login.networkError": "Không kết nối được máy chủ. Thử lại.",
    "document.loading": "Đang mở…",
    "document.unavailable": "Không khả dụng",
    "document.openError": "Không mở được bảng tính này (%{status}).",
    "document.serverError": "Không kết nối được máy chủ.",
    "document.editorError": "Không tải được trình soạn thảo.",
    "document.connecting": "Đang kết nối…",
    "document.connected": "Đã kết nối",
    "document.opening": "Đang mở…",
    "document.reconnecting": "Đang kết nối lại…",
    "document.name": "Tên hiển thị",
    "document.namePlaceholder": "Tên của mày",
    "document.renameButton": "Đổi tên bảng tính",
    "document.renameLabel": "Tên bảng tính",
    "document.renameError": "Không đổi được tên bảng tính. Thử lại.",
    "document.home": "Về trang chủ",
    "document.share": "Chia sẻ",
    "document.download": "Tải xuống",
    "document.history": "Lịch sử",
    "document.language": "Ngôn ngữ",
    "document.profile": "Hồ sơ và tên hiển thị",
    "document.more": "Thêm",
    "profile.title": "Hồ sơ",
    "profile.close": "Đóng",
    "profile.save": "Lưu",
    "profile.saveError": "Không lưu được tên hiển thị. Thử lại.",
    "document.refused": "Kết nối bị từ chối",
    "document.stopped": "Đã ngắt kết nối",
    "document.denied": "Liên kết không hợp lệ hoặc đã bị thu hồi. Hãy xin lại liên kết từ chủ sở hữu.",
    "share.title": "Chia sẻ bảng tính",
    "share.warning": "Bất kỳ ai có liên kết này đều có thể mở bảng tính theo quyền được cấp cho tới khi bạn thu hồi hoặc tạo liên kết mới. Đừng chia sẻ cho người không tin cậy.",
    "share.opening": "Đang mở liên kết…",
    "share.copyError": "Không sao chép được liên kết. Chọn liên kết rồi sao chép thủ công.",
    "share.copy": "Sao chép liên kết",
    "share.copied": "Đã sao chép",
    "share.close": "Đóng",
    "share.rotate": "Tạo liên kết mới",
    "share.rotated": "Liên kết mới đã sẵn sàng. Liên kết trước đó không còn dùng được.",
    "share.rotateError": "Không tạo được liên kết mới. Thử lại.",
    "share.revoke": "Thu hồi liên kết",
    "share.revoked": "Đã thu hồi. Kết nối mới bị chặn; phiên đang mở kết thúc khi ngắt kết nối.",
    "share.revokeError": "Không thu hồi được liên kết. Thử lại.",
    "share.createError": "Không tạo được liên kết. Thử lại.",
    "history.title": "Các phiên bản trước",
    "history.loading": "Đang tải…",
    "history.error": "Không tải được lịch sử: %{error}",
    "history.empty": "Chưa có phiên bản trước. Mỗi lần lưu bảng tính sẽ giữ lại một phiên bản.",
    "history.open": "Mở",
    "history.restore": "Khôi phục",
    "history.close": "Đóng",
    "history.restoring": "Đang khôi phục…",
    "history.restored": "Đã khôi phục. Tải lại trang này và nhờ người khác đang mở bảng tính cũng tải lại.",
    "history.restoreError": "Không khôi phục được: %{error}",
    "history.name": "Bảng tính",
  }),
});

export const SHEET_LOCALES = Object.freeze(["vi", "en-US"]);
export const SHEET_UI_KEYS = Object.freeze(Object.keys(SHEET_MESSAGES["en-US"]).sort());

export function normalizeSheetLocale(value) {
  return value === "en-US" ? "en-US" : "vi";
}

export function currentSheetLocale() {
  try {
    return normalizeSheetLocale(localStorage.getItem("sheet-locale"));
  } catch {
    return "vi";
  }
}

export function sheetMessage(key, locale = currentSheetLocale(), values = {}) {
  let value = SHEET_MESSAGES[normalizeSheetLocale(locale)][key]
    ?? SHEET_MESSAGES["en-US"][key]
    ?? key;
  for (const [name, replacement] of Object.entries(values)) {
    value = value.replaceAll(`%{${name}}`, String(replacement));
  }
  return value;
}

export function applySheetLocale(locale, root = document) {
  const next = normalizeSheetLocale(locale);
  try { localStorage.setItem("sheet-locale", next); } catch { /* private storage */ }
  const html = root.documentElement ?? root.ownerDocument?.documentElement;
  if (html) html.lang = next;
  for (const node of root.querySelectorAll?.("[data-i18n]") ?? []) {
    node.textContent = sheetMessage(node.dataset.i18n, next);
  }
  for (const node of root.querySelectorAll?.("[data-i18n-attr]") ?? []) {
    for (const pair of node.dataset.i18nAttr.split(",")) {
      const [attribute, key] = pair.split(":");
      if (attribute && key) node.setAttribute(attribute.trim(), sheetMessage(key.trim(), next));
    }
  }
  root.dispatchEvent?.(new CustomEvent("sheet-locale-change", { detail: { locale: next } }));
  return next;
}
