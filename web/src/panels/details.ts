import { formatUs } from '../renderer/overlay';

const FRIENDLY: Record<string, string> = {
  input_dims_json: 'Input Dims',
  input_strides_json: 'Input Strides',
  input_types_json: 'Input Types',
  concrete_inputs_json: 'Concrete Inputs',
  args_json: 'args',
};

/** Order-of-interest for the details table; everything else follows. */
const FIRST = [
  'name', 'cat', 'ts', 'dur', 'pid', 'tid', 'device', 'stream', 'correlation',
  'external_id', 'input_dims_json', 'input_types_json', 'concrete_inputs_json',
];

export class DetailsPanel {
  private panel = document.getElementById('details-panel') as HTMLElement;
  private title = document.getElementById('details-title') as HTMLElement;
  private body = document.getElementById('details-body') as HTMLElement;

  constructor(onClose: () => void) {
    (document.getElementById('details-close') as HTMLElement).onclick = () => {
      this.hide();
      onClose();
    };
  }

  show(details: Record<string, unknown>, t0: number): void {
    this.title.textContent = String(details.name ?? '');
    const table = document.createElement('table');

    const keys = [
      ...FIRST.filter((k) => k in details),
      ...Object.keys(details).filter((k) => !FIRST.includes(k)),
    ];
    for (const key of keys) {
      const value = details[key];
      if (value === null || value === undefined || key === 'name') continue;
      const tr = document.createElement('tr');
      const tk = document.createElement('td');
      tk.className = 'k';
      tk.textContent = FRIENDLY[key] ?? key;
      const tv = document.createElement('td');
      tv.className = 'v';
      tv.textContent = this.format(key, value, t0);
      tr.append(tk, tv);
      table.append(tr);
    }
    this.body.replaceChildren(table);
    this.panel.hidden = false;
  }

  private format(key: string, value: unknown, t0: number): string {
    if (key === 'ts' && typeof value === 'number') {
      return `${formatUs(value - t0)} (abs ${value.toFixed(3)} µs)`;
    }
    if (key === 'dur' && typeof value === 'number') return formatUs(value);
    if (typeof value === 'object') return JSON.stringify(value);
    return String(value);
  }

  hide(): void {
    this.panel.hidden = true;
  }
}
