/** The dashboard pages that are made with React. Every other page is still an old one. */
export const isDashboard = (path: string) => /^\/dashboard(\/(leads(\/\d+)?|visits|alerts))?$/.test(path)

/** The menu pages that are still old ones. Only pages that can be opened with a link. */
const isOldPage = (path: string) =>
  /^\/dashboard\/(projects(\/\d+)?|campaigns(\/\d+)?|connection|settings|users)$/.test(path)

/** The login is shown at the address that was asked for, so afterwards that same address
 *  is opened. It never comes from a link, so a login can't lead to another website. `next`
 *  is what Rust says: an admin or a new person must go somewhere else first. */
export function placeAfterLogin(next: string) {
  const { pathname, search } = location
  const asked = isDashboard(pathname) || isOldPage(pathname)
  return next === '/dashboard' && asked ? pathname + search : next
}

/** Loads a whole new page. In one place, so tests can watch it. */
export const browser = {
  open: (address: string) => location.assign(address),
}
