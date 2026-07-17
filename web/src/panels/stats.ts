import { formatUs } from '../renderer/overlay';

export interface AggRow {
  name: string;
  count: number;
  total: number;
  mean: number;
  p95: number;
  wait: number;
}

/** Per-name aggregate table, rendered into the shared side panel. */
export class StatsPanel {
  private panel = document.getElementById('details-panel') as HTMLElement;
  private title = document.getElementById('details-title') as HTMLElement;
  private body = document.getElementById('details-body') as HTMLElement;

  constructor(private onPick: (name: string) => void) {}

  show(rows: AggRow[], traceName: string): void {
    this.title.textContent = `Σ ${traceName}`;
    const table = document.createElement('table');
    table.className = 'stats-table';
    const head = document.createElement('tr');
    for (const h of ['name', 'n', 'total', 'mean', 'p95', 'wait']) {
      const th = document.createElement('td');
      th.className = 'k';
      th.textContent = h;
      head.append(th);
    }
    table.append(head);

    for (const r of rows) {
      const tr = document.createElement('tr');
      tr.className = 'stats-row';
      tr.title = `${r.name} — click to search`;
      const cells = [
        r.name,
        String(r.count),
        formatUs(r.total),
        formatUs(r.mean),
        formatUs(r.p95),
        r.wait > 0.05 ? formatUs(r.wait) : '',
      ];
      cells.forEach((c, i) => {
        const td = document.createElement('td');
        td.className = i === 0 ? 'v name' : 'v num';
        td.textContent = c;
        tr.append(td);
      });
      tr.onclick = () => this.onPick(r.name);
      table.append(tr);
    }
    this.body.replaceChildren(table);
    this.panel.hidden = false;
  }
}
