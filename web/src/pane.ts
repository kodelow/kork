import { RowModel, ROW_SECTION } from './trace';
import { Viewport } from './viewport';
import { QuadRenderer } from './renderer/gl';
import { buildFrameRows } from './renderer/rows';
import { Overlay, formatUs } from './renderer/overlay';
import { attachInteraction } from './interact';

export interface PaneCallbacks {
  /** User clicked a row; eventIdx >= 0 when it maps to a real event. */
  onSelect(pane: TracePane, eventIdx: number): void;
  onFocus(pane: TracePane): void;
  /** rowH/capUs changed via gestures in this pane — propagate to siblings. */
  onSharedChange(pane: TracePane): void;
  /** User scrolled this pane (for aligned A/B scroll sync). */
  onScroll(pane: TracePane): void;
  invalidateAll(): void;
}

/** One trace column: canvases, viewport, model, selection, search hits. */
export class TracePane {
  vp = new Viewport();
  model: RowModel | null = null;
  hovered = -1;
  selected = -1;
  partnerRow = -1;
  searchRows: Uint32Array<ArrayBufferLike> = new Uint32Array(0);
  searchSet = new Set<number>();
  /** A/B diff state: per-row 0 = n/a, 1 = matched, 2 = only in this pane. */
  alignStatus: Uint8Array | null = null;
  /** Diff accent for this pane's unmatched rows. */
  accent = '#ff6b6b';
  /** Extra tooltip line for aligned mode ("vs B: …"). */
  deltaFor: ((row: number) => string | null) | null = null;

  private glCanvas: HTMLCanvasElement;
  private overlayCanvas: HTMLCanvasElement;
  private tooltip: HTMLElement;
  private hint: HTMLElement;
  private label: HTMLElement;
  private renderer: QuadRenderer;
  private overlay: Overlay;

  constructor(
    public root: HTMLElement,
    private cb: PaneCallbacks,
  ) {
    this.glCanvas = root.querySelector('.gl-canvas')!;
    this.overlayCanvas = root.querySelector('.overlay-canvas')!;
    this.tooltip = root.querySelector('.tooltip')!;
    this.hint = root.querySelector('.drop-hint')!;
    this.label = root.querySelector('.pane-label')!;
    this.renderer = new QuadRenderer(this.glCanvas);
    this.overlay = new Overlay(this.overlayCanvas);

    this.glCanvas.addEventListener('webglcontextlost', (e) => e.preventDefault());

    attachInteraction(this.overlayCanvas, this.vp, {
      onViewChange: () => {
        cb.onFocus(this);
        cb.onScroll(this);
        cb.invalidateAll();
      },
      onSharedChange: () => {
        cb.onFocus(this);
        cb.onSharedChange(this);
      },
      onHover: (row, x, y) => this.onHover(row, x, y),
      onClick: (row) => {
        cb.onFocus(this);
        this.select(row);
      },
    });

    const ro = new ResizeObserver(() => this.resize());
    ro.observe(root);
  }

  resize(): void {
    const dpr = window.devicePixelRatio || 1;
    const w = this.root.clientWidth;
    const h = this.root.clientHeight;
    for (const c of [this.glCanvas, this.overlayCanvas]) {
      c.width = Math.max(1, Math.round(w * dpr));
      c.height = Math.max(1, Math.round(h * dpr));
    }
    this.vp.width = w;
    this.vp.height = h;
    this.vp.clamp();
    this.cb.invalidateAll();
  }

  load(model: RowModel): void {
    this.model = model;
    this.selected = this.hovered = -1;
    this.partnerRow = -1;
    this.vp.rowCount = model.rowCount;
    this.vp.scrollRows = 0;
    this.vp.clamp();
    this.hint.hidden = true;
    this.label.textContent =
      `${model.sourceName} — ${model.handle.stepCount()} steps, ${formatUs(model.timeSpan())}`;
  }

  /** Re-apply view settings (sort/group) and refresh search hits. */
  applyView(sort: number, group: boolean, needle: string): void {
    if (!this.model) return;
    this.model.setView(sort, group);
    this.vp.rowCount = this.model.rowCount;
    this.selected = this.hovered = -1;
    this.partnerRow = -1;
    this.vp.clamp();
    this.refreshSearch(needle);
  }

  refreshSearch(needle: string): Uint32Array<ArrayBufferLike> {
    this.searchRows = this.model?.handle.searchRows(needle) ?? new Uint32Array(0);
    this.searchSet = new Set(this.searchRows);
    return this.searchRows;
  }

  select(row: number): void {
    this.selected = row;
    this.partnerRow = -1;
    let eventIdx = -1;
    if (row >= 0 && this.model) {
      const meta = this.model.slice(row, 1).meta;
      if (meta.length > 0 && meta[0] !== ROW_SECTION) {
        const step = meta[4];
        eventIdx = this.model.handle.stepEvent(step);
        this.partnerRow = this.model.handle.partnerRow(step);
      }
    }
    this.cb.onSelect(this, eventIdx);
    this.cb.invalidateAll();
  }

  jumpTo(row: number): void {
    this.vp.scrollTo(row);
    this.select(row);
  }

  private onHover(row: number, x: number, y: number): void {
    if (row !== this.hovered) {
      this.hovered = row;
      this.updateTooltip(x, y);
      this.cb.invalidateAll();
    } else if (row >= 0) {
      this.positionTooltip(x, y);
    }
  }

  private updateTooltip(x: number, y: number): void {
    const model = this.model;
    if (!model || this.hovered < 0 || this.hovered >= model.rowCount) {
      this.tooltip.hidden = true;
      return;
    }
    const s = model.slice(this.hovered, 1);
    const [dur, wait] = s.times;
    const [kind, nameId, , count] = s.meta;
    this.tooltip.replaceChildren();
    const name = document.createElement('div');
    name.className = 'tt-name';
    name.textContent = (kind === ROW_SECTION ? '§ ' : '') + (model.names[nameId] ?? '');
    const meta = document.createElement('div');
    meta.className = 'tt-meta';
    const parts = [`#${this.hovered}`];
    if (count > 1) parts.push(`×${count}`);
    parts.push(formatUs(dur));
    if (wait > 0.05) parts.push(`+${formatUs(wait)} wait`);
    const delta = this.deltaFor?.(this.hovered);
    if (delta) parts.push(delta);
    meta.textContent = parts.join(' · ');
    this.tooltip.append(name, meta);
    this.tooltip.hidden = false;
    this.positionTooltip(x, y);
  }

  private positionTooltip(x: number, y: number): void {
    if (this.tooltip.hidden) return;
    const pad = 14;
    const bw = this.root.clientWidth;
    const tw = this.tooltip.offsetWidth;
    this.tooltip.style.left = `${x + pad + tw > bw ? Math.max(0, x - pad - tw) : x + pad}px`;
    this.tooltip.style.top = `${Math.min(y + pad, this.root.clientHeight - this.tooltip.offsetHeight - 4)}px`;
  }

  render(): void {
    const model = this.model;
    if (!model) {
      this.overlay.draw(null, this.vp, null, -1, -1, -1, new Uint32Array(0), null, this.accent);
      return;
    }
    const slice = model.slice(this.vp.firstRow(), this.vp.visibleRowCount());
    const frame = buildFrameRows(this.vp, slice, this.selected, this.hovered, this.searchSet);
    this.renderer.draw(frame.data, frame.count, this.vp.width, this.vp.height);
    this.overlay.draw(
      model, this.vp, frame, this.selected, this.hovered, this.partnerRow,
      this.searchRows, this.alignStatus, this.accent,
    );
  }
}
