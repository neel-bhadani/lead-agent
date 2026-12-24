import { useRef, useState, type SyntheticEvent } from 'react'
import { ApiError } from '../api'
import { FormError } from '../pages/AccountPage'
import { Button, Card, Dialog, Input, Select, useToast } from '../ui'
import { useDashboard, useDraft } from './context'
import { afterShown } from './parts'
import { markSold, undoSale, type LeadData, type Question } from './data'

/** Only a person can mark a sale. Rust checks everything, and asks about the units left
 *  before it saves anything. */
export function SaleCard({ lead, sale }: { lead: number; sale: LeadData['sale'] }) {
  const { frame, reload, send } = useDashboard()
  const { value: form, change, clear } = useDraft(`sale ${lead}`, { unit: '', sold_on: sale.today, price_lakh: '' })
  const [question, setQuestion] = useState<Question>()
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const toast = useToast()
  const { current } = sale
  const box = useRef<HTMLDivElement>(null)

  async function mark(reduce?: 'yes' | 'no') {
    if (busy) return
    setBusy(true)
    setError('')
    // A mistake in the form is shown in the form, everything else as for other buttons.
    const answer = await send(markSold(lead, { ...form, reduce }, frame.csrf).catch((problem) => {
      if (!(problem instanceof ApiError) || problem.status !== 422) throw problem
      setError(problem.message)
    }))
    setQuestion(answer?.question)
    if (answer?.saved) {
      clear()
      await reload()
      toast('good', 'The lead is marked as sold.')
      afterShown(() => box.current)
    }
    setBusy(false)
  }

  async function undo() {
    if (busy || !current) return
    setBusy(true)
    const answer = await send(undoSale(lead, current.id, frame.csrf))
    await reload()
    if (answer) toast('good', answer.undone ? 'The sale is undone.' : 'This sale was already changed. The page shows how it is now.')
    setBusy(false)
    afterShown(() => box.current)
  }

  function submit(event: SyntheticEvent) {
    event.preventDefault()
    mark()
  }

  return (
    <Card title="Sale">
      <div ref={box} tabIndex={-1} aria-label="Sale" role="group" className="sale-box">
      {current ? (
        <>
          <p><strong>Sold: {current.text}</strong></p>
          <p className="muted">{current.marked}</p>
          <p><Button look="danger" busy={busy} onClick={undo}>Undo this sale</Button></p>
        </>
      ) : sale.elsewhere ? <p>Sold, in a project that you can't see.</p>
        : sale.projects.length === 0 ? <p className="muted">There is no project with unit types yet, so a sale can't be marked.</p>
        : (
          <form className="sale" onSubmit={submit}>
            <FormError>{error}</FormError>
            <Select label="Project and unit type" required value={form.unit} onChange={(event) => change({ unit: event.target.value })}>
              <option value="">Choose</option>
              {sale.projects.map((project) => (
                <optgroup key={project.name} label={project.name}>
                  {project.units.map(({ id, name }) => <option key={id} value={id}>{project.name}: {name}</option>)}
                </optgroup>
              ))}
            </Select>
            <Input label="Date of the sale" type="date" max={sale.today} required value={form.sold_on} onChange={(event) => change({ sold_on: event.target.value })} />
            <Input label="Sale price in lakh rupees" hint="Optional" type="number" min="1" max="10000" step="any" value={form.price_lakh} onChange={(event) => change({ price_lakh: event.target.value })} />
            <Button look="main" type="submit" busy={busy}>Mark as sold</Button>
          </form>
        )}
      {frame.connected && <p className="muted">The sale is saved only here. Please also update your CRM, because this app doesn't change it there.</p>}
      {sale.undone.length > 0 && (
        <>
          <h3>Undone</h3>
          <ul className="rows">
            {sale.undone.map((old) => <li key={old.id}><p>{old.text}</p><small className="muted">{old.marked}. {old.undone}</small></li>)}
          </ul>
        </>
      )}
      <Dialog
        open={question !== undefined}
        title={question ? `Reduce units left from ${question.before} to ${question.after}?` : ''}
        onClose={() => setQuestion(undefined)}
        buttons={question && (
          <>
            <Button look="danger" onClick={() => setQuestion(undefined)}>Cancel</Button>
            <Button busy={busy} onClick={() => mark('no')}>No, keep {question.before}</Button>
            <Button look="main" busy={busy} onClick={() => mark('yes')}>Yes, reduce it</Button>
          </>
        )}
      >
        {question && (
          <p>The sale is not saved yet. {question.name}.{question.after === 0 && ' It then becomes Sold out.'} Undoing the sale gives the unit back.</p>
        )}
      </Dialog>
      </div>
    </Card>
  )
}
