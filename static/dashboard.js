// Keeps the scroll position when a page is refreshed, or comes back after a
// button such as "Mark as done". Search and filters are in the address already.
const key = "scroll " + location.pathname + location.search;
const reloaded = performance.getEntriesByType("navigation")[0]?.type === "reload";
const saved = JSON.parse(sessionStorage.getItem(key) || "null");
sessionStorage.removeItem(key);
if (saved && (reloaded || saved.keep)) window.scrollTo(0, saved.top);

let keep = false;
document.addEventListener("submit", (event) => {
  keep = event.target.hasAttribute("data-keep-scroll");
});
window.addEventListener("pagehide", () => {
  sessionStorage.setItem(key, JSON.stringify({ top: window.scrollY, keep }));
});

// "Add another" copies the empty row at the end of a list. Without JavaScript there
// is always one empty row, and saving adds the next one.
document.addEventListener("click", (event) => {
  const list = event.target.closest("[data-add]")?.parentElement.querySelector("[data-list]");
  if (!list) return;
  const row = list.lastElementChild.cloneNode(true);
  for (const input of row.querySelectorAll("input, textarea")) input.value = "";
  list.append(row);
  row.querySelector("input, textarea").focus();
});

// Fills the Connection form with the address and names of the fake CRM.
document.querySelector("[data-fill-fake]")?.addEventListener("click", () => {
  for (const input of document.querySelectorAll("[data-fake]")) input.value = input.dataset.fake;
});
