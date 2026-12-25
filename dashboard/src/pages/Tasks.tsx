import { Search, ChevronLeft, ChevronRight } from 'lucide-react'
import { useState } from 'react'
import { statuses, type Task } from '../api'
import { filterTasks, type Filter } from '../model'
import { TaskTable } from '../components/TaskTable'

const filters: Filter[] = ['All', ...statuses, 'Ready', 'Delayed']
export function Tasks({ tasks, onOpen, initial }: {
  tasks: Task[]; onOpen: (id: string) => void; initial: string
}) {
  const [query, search] = useState('')
  const [filter, set] = useState<Filter>(filters.find(f => f === initial) ?? 'All')
  const [page, go] = useState(0)
  const matches = filterTasks(tasks, query, filter)
  const last = Math.max(0, Math.ceil(matches.length / 20) - 1)
  const current = Math.min(page, last)
  return <section className="panel">
    <div className="filters">
      <label><Search size={17}/><input type="search" placeholder="Search task ID or worker" aria-label="Search tasks"
        value={query} onChange={e => { search(e.target.value); go(0) }}/></label>
      <select aria-label="Filter status" value={filter}
        onChange={e => { set(e.target.value as Filter); go(0) }}>
        {filters.map(f => <option key={f} value={f}>{f === 'All' ? 'All statuses' : f}</option>)}
      </select>
    </div>
    <TaskTable tasks={matches.slice(current*20, current*20+20)} onOpen={onOpen} filtered={tasks.length > 0}/>
    <footer className="pager">
      <span>{matches.length} of {tasks.length} tasks</span>
      <button aria-label="Previous page" disabled={current === 0} onClick={() => go(current-1)}><ChevronLeft/></button>
      {current+1} / {last+1}
      <button aria-label="Next page" disabled={current === last} onClick={() => go(current+1)}><ChevronRight/></button>
    </footer>
  </section>
}
