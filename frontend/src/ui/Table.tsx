import type { ReactNode } from 'react'

export type Column<Row> = {
  label: string
  cell: (row: Row) => ReactNode
  /** Numbers go to the right, so they are easy to compare. */
  number?: boolean
  /** The name of the row. On a phone it is the heading of the card. */
  title?: boolean
  /** Left out on a phone. The page of the row has it too. */
  extra?: boolean
}

type TableProps<Row> = {
  caption: string
  columns: Column<Row>[]
  rows: Row[]
  rowKey: (row: Row) => string | number
}

/** The roles look unnecessary, but the layout as cards takes the real ones away. */
export function Table<Row>({ caption, columns, rows, rowKey }: TableProps<Row>) {
  return (
    <div className="table-box"><table className="table" role="table">
      <caption>{caption}</caption>
      <thead role="rowgroup">
        <tr role="row">
          {columns.map(({ label, number }) => (
            <th key={label} role="columnheader" scope="col" className={number ? 'number' : undefined}>{label}</th>
          ))}
        </tr>
      </thead>
      <tbody role="rowgroup">
        {rows.map((row) => (
          <tr key={rowKey(row)} role="row">
            {columns.map(({ label, cell, number, title, extra }) => (
              <td key={label} role="cell" data-label={label} className={title ? 'title' : number ? 'number' : extra ? 'extra' : undefined}>{cell(row)}</td>
            ))}
          </tr>
        ))}
      </tbody>
    </table></div>
  )
}
