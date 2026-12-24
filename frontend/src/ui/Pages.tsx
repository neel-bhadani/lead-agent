import { Button } from './Button'

type PagesProps = { page: number; pages: number; onPage: (page: number) => void }

/** Previous and next. Shows nothing if everything fits on one page. */
export function Pages({ page, pages, onPage }: PagesProps) {
  if (pages <= 1) return null
  return (
    <nav className="pages" aria-label="Pages of this list">
      <Button disabled={page <= 1} onClick={() => onPage(page - 1)}>Previous</Button>
      <span>Page {page} of {pages}</span>
      <Button disabled={page >= pages} onClick={() => onPage(page + 1)}>Next</Button>
    </nav>
  )
}
