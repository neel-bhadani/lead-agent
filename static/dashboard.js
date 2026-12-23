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
