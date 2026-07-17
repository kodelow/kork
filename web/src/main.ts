import './style.css';
import init, { TraceHandle } from './wasm-pkg/kork_wasm';
import { RowModel } from './trace';
import { TracePane } from './pane';
import { formatUs } from './renderer/overlay';
import { DetailsPanel } from './panels/details';
import { SearchPanel } from './panels/search';
import { StatsPanel } from './panels/stats';

const $ = (id: string) => document.getElementById(id)!;

/** Parse "150", "150us", "2.5 ms", "1s" into microseconds. */
function parseUs(text: string): number | null {
  const m = /^\s*([\d.]+)\s*(ns|us|µs|ms|s)?\s*$/i.exec(text);
  if (!m) return null;
  const v = parseFloat(m[1]);
  if (!isFinite(v) || v <= 0) return null;
  const unit = (m[2] ?? 'µs').toLowerCase();
  const mult = unit === 'ns' ? 0.001 : unit === 'ms' ? 1000 : unit === 's' ? 1_000_000 : 1;
  return v * mult;
}

/** Round up to a "nice" 1/2/5·10^k value. */
function niceCap(us: number): number {
  if (us <= 0) return 100;
  const mag = 10 ** Math.floor(Math.log10(us));
  for (const m of [1, 2, 5, 10]) {
    if (m * mag >= us) return m * mag;
  }
  return 10 * mag;
}

class App {
  private capInput = $('cap-input') as HTMLInputElement;
  private sortSelect = $('sort-select') as HTMLSelectElement;
  private groupCheck = $('group-check') as HTMLInputElement;

  private panes: TracePane[] = [];
  private paneB = $('pane-b') as HTMLElement;
  private focused: TracePane;
  private dirty = true;

  private alignOn = false;
  /** rowA -> rowB and rowB -> rowA under the aligned (sequence, ungrouped) view. */
  private rowMaps: [Int32Array, Int32Array] | null = null;

  private details = new DetailsPanel(() => {
    this.focused.selected = -1;
    this.focused.partnerRow = -1;
    this.invalidate();
  });

  private stats = new StatsPanel((name) => this.search.set(name));

  private search = new SearchPanel(
    (needle) => {
      // Highlight in every pane; navigate within the focused one.
      let focusedHits: Uint32Array<ArrayBufferLike> = new Uint32Array(0);
      for (const p of this.panes) {
        const hits = p.refreshSearch(needle);
        if (p === this.focused) focusedHits = hits;
      }
      this.invalidate();
      return focusedHits as Uint32Array;
    },
    () => this.invalidate(),
    (row) => this.focused.jumpTo(row),
  );

  constructor() {
    const callbacks = {
      onSelect: (pane: TracePane, eventIdx: number) => this.showDetails(pane, eventIdx),
      onFocus: (pane: TracePane) => this.setFocus(pane),
      onSharedChange: (pane: TracePane) => this.propagateShared(pane),
      onScroll: (pane: TracePane) => this.syncScroll(pane),
      invalidateAll: () => this.invalidate(),
    };
    this.panes = [new TracePane($('pane-a') as HTMLElement, callbacks)];
    this.focused = this.panes[0];
    this.attachDrop();
    this.attachControls();
    this.attachPerfetto();
    this.attachAlign();
    this.attachStatsAndExport();
    requestAnimationFrame(() => this.frame());

    (window as any).__kork = {
      app: this,
      get rowCounts() {
        return (this.app as App).panes.map((p) => p.model?.rowCount ?? 0);
      },
      get stepCount() {
        return (this.app as App).panes[0].model?.handle.stepCount() ?? 0;
      },
      get capUs() {
        return (this.app as App).panes[0].vp.capUs;
      },
    };
  }

  invalidate(): void {
    this.dirty = true;
  }

  private frame(): void {
    if (this.dirty) {
      this.dirty = false;
      for (const p of this.panes) p.render();
    }
    requestAnimationFrame(() => this.frame());
  }

  private setFocus(pane: TracePane): void {
    if (this.focused !== pane) {
      this.focused = pane;
      this.search.refresh();
    }
  }

  private propagateShared(source: TracePane): void {
    for (const p of this.panes) {
      if (p !== source) {
        p.vp.capUs = source.vp.capUs;
        p.vp.rowH = source.vp.rowH;
        p.vp.clamp();
      }
    }
    this.syncCapInput();
    this.invalidate();
  }

  private showDetails(pane: TracePane, eventIdx: number): void {
    for (const p of this.panes) {
      if (p !== pane) {
        p.selected = -1;
        p.partnerRow = -1;
      }
    }
    this.setFocus(pane);
    if (eventIdx >= 0 && pane.model) {
      this.details.show(JSON.parse(pane.model.handle.eventDetailsJson(eventIdx)), pane.model.handle.t0());
    } else {
      this.details.hide();
    }
  }

  // ---- loading ----

  async loadBuffer(buf: ArrayBuffer, name: string, target?: TracePane): Promise<void> {
    try {
      const bytes = new Uint8Array(buf);
      const isParquet =
        bytes.length > 4 &&
        bytes[0] === 0x50 && bytes[1] === 0x41 && bytes[2] === 0x52 && bytes[3] === 0x31; // "PAR1"
      let i = 0;
      while (i < bytes.length && (bytes[i] === 0x20 || bytes[i] === 0x09 || bytes[i] === 0x0a || bytes[i] === 0x0d)) i++;
      const firstChar = i < bytes.length ? String.fromCharCode(bytes[i]) : '';
      if (!isParquet && firstChar !== '{' && firstChar !== '[') {
        throw new Error('not a Kineto JSON trace or kork Parquet file');
      }
      const handle = isParquet
        ? TraceHandle.fromParquet(bytes)
        : TraceHandle.fromJson(bytes, name);
      this.attachTrace(new RowModel(handle, name), target);
    } catch (e) {
      toast(`Failed to load ${name}: ${e instanceof Error ? e.message : e}`);
    }
  }

  private ensurePaneB(): TracePane {
    if (this.panes.length < 2) {
      this.paneB.hidden = false;
      this.panes.push(
        new TracePane(this.paneB, {
          onSelect: (pane, eventIdx) => this.showDetails(pane, eventIdx),
          onFocus: (pane) => this.setFocus(pane),
          onSharedChange: (pane) => this.propagateShared(pane),
          onScroll: (pane) => this.syncScroll(pane),
          invalidateAll: () => this.invalidate(),
        }),
      );
      this.panes[0].resize();
    }
    return this.panes[1];
  }

  private attachTrace(model: RowModel, target?: TracePane): void {
    if (this.alignOn) this.disableAlign();
    const pane = target ?? (this.panes[0].model === null ? this.panes[0] : this.ensurePaneB());
    // Apply current view settings before first render.
    model.setView(Number(this.sortSelect.value), this.groupCheck.checked);
    pane.load(model);
    pane.vp.rowCount = model.rowCount;

    if (pane === this.panes[0]) {
      const [, p95, , max] = model.stats;
      const cap = niceCap(p95 > 0 ? p95 : max > 0 ? max : 100);
      for (const p of this.panes) p.vp.capUs = cap;
    } else {
      pane.vp.capUs = this.panes[0].vp.capUs;
      pane.vp.rowH = this.panes[0].vp.rowH;
    }
    this.syncCapInput();
    for (const el of [this.capInput, this.sortSelect, this.groupCheck]) el.disabled = false;
    ($('perfetto-btn') as HTMLButtonElement).disabled = false;
    ($('stats-btn') as HTMLButtonElement).disabled = false;
    ($('parquet-btn') as HTMLButtonElement).disabled = false;
    ($('align-btn') as HTMLButtonElement).disabled =
      !(this.panes.length === 2 && this.panes.every((p) => p.model !== null));
    this.setFocus(pane);
    this.search.enable();
    pane.refreshSearch('');
    this.details.hide();
    this.invalidate();
  }

  // ---- controls ----

  private attachStatsAndExport(): void {
    ($('stats-btn') as HTMLButtonElement).onclick = () => {
      const model = this.focused.model ?? this.panes[0].model;
      if (!model) return;
      this.stats.show(JSON.parse(model.handle.aggregateJson()), model.sourceName);
    };
    ($('parquet-btn') as HTMLButtonElement).onclick = () => {
      const model = this.focused.model ?? this.panes[0].model;
      if (!model) return;
      try {
        const bytes = new Uint8Array(model.handle.toParquet());
        const url = URL.createObjectURL(new Blob([bytes.buffer as ArrayBuffer], { type: 'application/octet-stream' }));
        const a = document.createElement('a');
        a.href = url;
        a.download = model.sourceName.replace(/\.\w+$/, '') + '.parquet';
        a.click();
        URL.revokeObjectURL(url);
      } catch (e) {
        toast(`Parquet export failed: ${e instanceof Error ? e.message : e}`);
      }
    };
  }

  // ---- A/B alignment ----

  private attachAlign(): void {
    ($('align-btn') as HTMLButtonElement).onclick = () => this.toggleAlign();
  }

  private toggleAlign(): void {
    const btn = $('align-btn') as HTMLButtonElement;
    if (this.alignOn) {
      this.disableAlign();
      return;
    }
    if (this.panes.length < 2 || !this.panes[0].model || !this.panes[1].model) return;
    // Alignment is defined over the sequence-ordered, ungrouped view.
    this.sortSelect.value = '0';
    this.groupCheck.checked = false;
    for (const p of this.panes) p.applyView(0, false, this.search.needle());
    this.sortSelect.disabled = this.groupCheck.disabled = true;
    this.computeAlignment();
    this.alignOn = true;
    btn.classList.add('active');
    this.syncScroll(this.panes[0]);
    this.invalidate();
  }

  private disableAlign(): void {
    this.alignOn = false;
    this.rowMaps = null;
    ($('align-btn') as HTMLButtonElement).classList.remove('active');
    this.sortSelect.disabled = this.groupCheck.disabled = this.panes[0].model === null;
    for (const p of this.panes) {
      p.alignStatus = null;
      p.deltaFor = null;
    }
    this.invalidate();
  }

  private computeAlignment(): void {
    const [A, B] = this.panes;
    const ha = A.model!.handle;
    const hb = B.model!.handle;
    const bOfA = ha.alignWith(hb);
    const mapA = new Int32Array(A.model!.rowCount).fill(-1);
    const mapB = new Int32Array(B.model!.rowCount).fill(-1);
    const stA = new Uint8Array(A.model!.rowCount);
    const stB = new Uint8Array(B.model!.rowCount);

    const nsA = ha.stepCount();
    for (let s = 0; s < nsA; s++) {
      const rA = ha.rowOfStep(s);
      if (rA < 0) continue;
      const sb = bOfA[s];
      if (sb >= 0) {
        const rB = hb.rowOfStep(sb);
        stA[rA] = 1;
        stB[rB] = 1;
        if (mapA[rA] < 0) mapA[rA] = rB;
        if (mapB[rB] < 0) mapB[rB] = rA;
      } else if (stA[rA] === 0) {
        stA[rA] = 2;
      }
    }
    // B steps never touched by a match are B-only.
    const nsB = hb.stepCount();
    for (let s = 0; s < nsB; s++) {
      const rB = hb.rowOfStep(s);
      if (rB >= 0 && stB[rB] === 0) stB[rB] = 2;
    }

    this.rowMaps = [mapA, mapB];
    A.alignStatus = stA;
    B.alignStatus = stB;
    A.accent = '#ff6b6b'; // steps only in A read as "removed in B"
    B.accent = '#5fd08a'; // steps only in B read as "added"
    A.deltaFor = (row) => this.alignDelta(0, row);
    B.deltaFor = (row) => this.alignDelta(1, row);
  }

  private alignDelta(side: 0 | 1, row: number): string | null {
    if (!this.rowMaps) return null;
    const map = this.rowMaps[side];
    const otherPane = this.panes[1 - side];
    if (row < 0 || row >= map.length || map[row] < 0 || !otherPane.model) return null;
    const mine = this.panes[side].model!.slice(row, 1).times[0];
    const theirs = otherPane.model.slice(map[row], 1).times[0];
    const label = side === 0 ? 'B' : 'A';
    if (mine <= 0) return `${label}: ${formatUs(theirs)}`;
    const pct = ((theirs - mine) / mine) * 100;
    const sign = pct >= 0 ? '+' : '';
    return `${label}: ${formatUs(theirs)} (${sign}${pct.toFixed(0)}%)`;
  }

  /** Keep the other pane's viewport anchored to the matched row. */
  private syncScroll(source: TracePane): void {
    if (!this.alignOn || !this.rowMaps || this.panes.length < 2) return;
    const side = source === this.panes[0] ? 0 : 1;
    const map = this.rowMaps[side];
    const target = this.panes[1 - side];
    const center = Math.round(source.vp.scrollRows + source.vp.rowAreaH() / source.vp.rowH / 2);
    for (let d = 0; d < 800; d++) {
      for (const r of d === 0 ? [center] : [center - d, center + d]) {
        if (r >= 0 && r < map.length && map[r] >= 0) {
          target.vp.scrollRows = map[r] - (r - source.vp.scrollRows);
          target.vp.clamp();
          return;
        }
      }
    }
  }

  private attachPerfetto(): void {
    const btn = $('perfetto-btn') as HTMLButtonElement;
    btn.onclick = () => {
      const model = this.focused.model ?? this.panes[0].model;
      if (!model) return;
      const bytes = model.handle.toPerfetto();
      const ORIGIN = 'https://ui.perfetto.dev';
      const win = window.open(ORIGIN);
      if (!win) {
        toast('Popup blocked — allow popups to open Perfetto UI.');
        return;
      }
      // Documented deep-link handshake: ping until the UI answers PONG,
      // then post the trace buffer.
      const timer = window.setInterval(() => win.postMessage('PING', ORIGIN), 250);
      const onMessage = (e: MessageEvent) => {
        if (e.origin !== ORIGIN || e.data !== 'PONG') return;
        window.clearInterval(timer);
        window.removeEventListener('message', onMessage);
        win.postMessage(
          {
            perfetto: {
              buffer: bytes.buffer,
              title: `kork: ${model.sourceName}`,
              fileName: model.sourceName.replace(/\.\w+$/, '') + '.pftrace',
            },
          },
          ORIGIN,
        );
      };
      window.addEventListener('message', onMessage);
      window.setTimeout(() => {
        window.clearInterval(timer);
        window.removeEventListener('message', onMessage);
      }, 30000);
    };
  }

  private attachControls(): void {
    this.capInput.addEventListener('change', () => {
      const us = parseUs(this.capInput.value);
      if (us === null) {
        this.syncCapInput();
        return;
      }
      for (const p of this.panes) p.vp.capUs = us;
      this.syncCapInput();
      this.invalidate();
    });
    const applyView = () => {
      for (const p of this.panes) {
        p.applyView(Number(this.sortSelect.value), this.groupCheck.checked, this.search.needle());
      }
      this.details.hide();
      this.search.refresh();
      this.invalidate();
    };
    this.sortSelect.addEventListener('change', applyView);
    this.groupCheck.addEventListener('change', applyView);
  }

  private syncCapInput(): void {
    this.capInput.value = formatUs(this.panes[0].vp.capUs);
  }

  private attachDrop(): void {
    const paneOf = (x: number): TracePane | undefined => {
      // No trace yet -> pane A. Otherwise: left half replaces A, right half
      // loads/replaces B (creating it on first use).
      if (this.panes[0].model === null) return this.panes[0];
      return x < window.innerWidth / 2 ? this.panes[0] : this.ensurePaneB();
    };
    window.addEventListener('dragover', (e) => {
      e.preventDefault();
      const idx = this.panes[0].model === null || e.clientX < window.innerWidth / 2 ? 0 : 1;
      $('pane-a').classList.toggle('dragover', idx === 0);
      this.paneB.classList.toggle('dragover', idx === 1 && !this.paneB.hidden);
    });
    window.addEventListener('dragleave', () => {
      $('pane-a').classList.remove('dragover');
      this.paneB.classList.remove('dragover');
    });
    window.addEventListener('drop', async (e) => {
      e.preventDefault();
      $('pane-a').classList.remove('dragover');
      this.paneB.classList.remove('dragover');
      const file = e.dataTransfer?.files?.[0];
      if (file) this.loadBuffer(await file.arrayBuffer(), file.name, paneOf(e.clientX));
    });
  }
}

function toast(msg: string): void {
  const el = $('toast');
  el.textContent = msg;
  el.hidden = false;
  window.setTimeout(() => (el.hidden = true), 6000);
}

async function fetchInto(app: App, name: string, target: 'a' | 'b'): Promise<void> {
  try {
    // Resolve against the deploy base so ?trace= works under a subpath
    // (e.g. kodelow.com/kork/); absolute URLs pass through for remote traces.
    const url = /^https?:\/\//.test(name)
      ? name
      : `${import.meta.env.BASE_URL}${encodeURIComponent(name)}`;
    const res = await fetch(url);
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const buf = await res.arrayBuffer();
    // Pane targeting: A first, then B via the app's default placement.
    await app.loadBuffer(buf, name, undefined);
    void target;
  } catch (e) {
    toast(`Could not fetch ${name}: ${e instanceof Error ? e.message : e}`);
  }
}

async function boot(): Promise<void> {
  await init();
  const app = new App();
  const params = new URLSearchParams(location.search);
  const a = params.get('trace');
  const b = params.get('b');
  if (a) await fetchInto(app, a, 'a');
  if (b) await fetchInto(app, b, 'b');
}

boot();
