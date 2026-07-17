import type { RowModel } from '../trace';
import { KIND_GPU, KIND_RUNTIME, ROW_GROUP, ROW_SECTION } from '../trace';
import type { Viewport } from '../viewport';
import type { FrameRows } from './rows';
import { BAR_MARGIN_R, BAR_X0, HEADER_H, LABEL_W } from '../layout';

export function formatUs(us: number): string {
  const abs = Math.abs(us);
  if (abs >= 1_000_000) return `${(us / 1_000_000).toFixed(2)} s`;
  if (abs >= 1_000) return `${(us / 1_000).toFixed(2)} ms`;
  if (abs >= 10) return `${us.toFixed(0)} µs`;
  return `${us.toFixed(1)} µs`;
}

function niceStep(rawStep: number): number {
  const mag = 10 ** Math.floor(Math.log10(rawStep));
  for (const m of [1, 2, 5, 10]) {
    if (m * mag >= rawStep) return m * mag;
  }
  return 10 * mag;
}

const KIND_COLOR = ['#7aa2f7', '#e0af68', '#9ece6a']; // cpu, runtime, gpu
const BG = '#16181d';
const PANEL = '#1e2128';
const SECTION_BG = '#252a33';
const BORDER = '#2c313a';
const FG = '#d5d9e0';
const DIM = '#7d8590';

export class Overlay {
  private ctx: CanvasRenderingContext2D;

  constructor(canvas: HTMLCanvasElement) {
    this.ctx = canvas.getContext('2d')!;
  }

  draw(
    model: RowModel | null,
    vp: Viewport,
    frame: FrameRows | null,
    selected: number,
    hovered: number,
    partnerRow: number,
    searchRows: Uint32Array<ArrayBufferLike>,
    alignStatus: Uint8Array | null,
    accent: string,
  ): void {
    const ctx = this.ctx;
    const dpr = window.devicePixelRatio || 1;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, vp.width, vp.height);
    if (!model || !frame) return;

    this.drawRowChrome(model, vp, frame, selected, hovered, alignStatus, accent);
    this.drawPartnerLink(vp, frame, selected, partnerRow);
    this.drawHeader(vp, frame.barAreaW);
    this.drawSearchMinimap(vp, searchRows);
  }

  private drawRowChrome(
    model: RowModel,
    vp: Viewport,
    frame: FrameRows,
    selected: number,
    hovered: number,
    alignStatus: Uint8Array | null,
    accent: string,
  ): void {
    const ctx = this.ctx;
    ctx.save();
    // Gutter background.
    ctx.fillStyle = PANEL;
    ctx.fillRect(0, 0, LABEL_W, vp.height);
    ctx.strokeStyle = BORDER;
    ctx.beginPath();
    ctx.moveTo(LABEL_W + 0.5, 0);
    ctx.lineTo(LABEL_W + 0.5, vp.height);
    ctx.stroke();

    ctx.font = '11px ui-monospace, monospace';
    ctx.textBaseline = 'middle';

    for (const r of frame.rows) {
      const cy = r.y + r.h / 2;
      if (cy < HEADER_H || cy > vp.height + r.h) continue;
      const name = model.names[r.nameId] ?? '';

      if (r.kind === ROW_SECTION) {
        // Full-width section band with aggregate totals.
        ctx.fillStyle = SECTION_BG;
        ctx.fillRect(0, r.y - 2, vp.width, r.h + 4);
        ctx.strokeStyle = BORDER;
        ctx.beginPath();
        ctx.moveTo(0, r.y - 2.5);
        ctx.lineTo(vp.width, r.y - 2.5);
        ctx.stroke();
        ctx.fillStyle = FG;
        ctx.font = 'bold 11px system-ui, sans-serif';
        ctx.fillText(this.ellipsize(`§ ${name}`, LABEL_W - 20), 8, cy);
        ctx.font = '11px ui-monospace, monospace';
        ctx.fillStyle = DIM;
        ctx.fillText(`${r.count} steps · Σ ${formatUs(r.dur)}`, BAR_X0, cy);
        continue;
      }

      // Row highlight for hover/selection.
      if (r.row === selected || r.row === hovered) {
        ctx.fillStyle = r.row === selected ? 'rgba(77,163,255,0.12)' : 'rgba(255,255,255,0.05)';
        ctx.fillRect(0, r.y - 2, vp.width, r.h + 4);
      }

      // A/B diff marker: rows with no counterpart in the other pane.
      if (alignStatus && alignStatus[r.row] === 2) {
        ctx.fillStyle = accent;
        ctx.fillRect(0, r.y - 1, 4, r.h + 2);
        ctx.globalAlpha = 0.07;
        ctx.fillRect(4, r.y - 1, vp.width - 4, r.h + 2);
        ctx.globalAlpha = 1;
      }

      // Kind chip + name (with ×N for groups) in the gutter.
      ctx.fillStyle = KIND_COLOR[r.catKind] ?? DIM;
      ctx.fillRect(8, cy - 3, 6, 6);
      ctx.fillStyle = r.catKind === KIND_GPU ? '#c8e6b0' : r.catKind === KIND_RUNTIME ? '#ecd3a5' : FG;
      if (vp.rowH >= 11) {
        const label = r.kind === ROW_GROUP ? `${name} ×${r.count}` : name;
        ctx.fillText(this.ellipsize(label, LABEL_W - 34), 20, cy);
      }

      // Annotation and break glyphs; bar is left-aligned, wait trails.
      const areaRight = BAR_X0 + frame.barAreaW;
      let label = formatUs(r.dur);
      if (r.kind === ROW_GROUP) label = `Σ ${label}`;
      if (r.waitTruncated) label += `  (+${formatUs(r.wait)} wait)`;
      if (r.truncated) {
        this.drawBreak(areaRight - 26, r.y, r.h);
        this.annotate(label, areaRight - 34, cy, 'right', true);
      } else if (vp.rowH >= 11) {
        const tail = BAR_X0 + r.barW + r.waitW;
        if (r.waitTruncated && r.waitW > 12) this.drawBreak(r.waitX + r.waitW * 0.6, r.y, r.h);
        const w = ctx.measureText(label).width;
        if (tail + 6 + w < areaRight) {
          ctx.fillStyle = DIM;
          ctx.fillText(label, tail + 6, cy);
        } else {
          this.annotate(label, areaRight, cy, 'right', false);
        }
      }
    }
    ctx.restore();
  }

  /** Annotation text with a dark backing pill so it stays readable on bars. */
  private annotate(text: string, x: number, cy: number, align: 'left' | 'right', strong: boolean): void {
    const ctx = this.ctx;
    const w = ctx.measureText(text).width;
    const bx = align === 'right' ? x - w : x;
    ctx.fillStyle = 'rgba(13,15,18,0.78)';
    ctx.fillRect(bx - 3, cy - 7, w + 6, 14);
    ctx.fillStyle = strong ? FG : DIM;
    ctx.fillText(text, bx, cy);
  }

  /** Comic-strip style cut: a slanted background gap with two edge lines. */
  private drawBreak(x: number, y: number, h: number): void {
    const ctx = this.ctx;
    const slant = 4;
    ctx.save();
    ctx.fillStyle = BG;
    ctx.beginPath();
    ctx.moveTo(x + slant, y - 1);
    ctx.lineTo(x + slant + 7, y - 1);
    ctx.lineTo(x - slant + 7, y + h + 1);
    ctx.lineTo(x - slant, y + h + 1);
    ctx.closePath();
    ctx.fill();
    ctx.strokeStyle = FG;
    ctx.lineWidth = 1;
    for (const off of [0, 7]) {
      ctx.beginPath();
      ctx.moveTo(x + slant + off, y - 1);
      ctx.lineTo(x - slant + off, y + h + 1);
      ctx.stroke();
    }
    ctx.restore();
  }

  private drawHeader(vp: Viewport, barAreaW: number): void {
    const ctx = this.ctx;
    ctx.save();
    ctx.fillStyle = PANEL;
    ctx.fillRect(0, 0, vp.width, HEADER_H);
    ctx.strokeStyle = BORDER;
    ctx.beginPath();
    ctx.moveTo(0, HEADER_H - 0.5);
    ctx.lineTo(vp.width, HEADER_H - 0.5);
    ctx.stroke();

    ctx.font = '11px system-ui, sans-serif';
    ctx.textBaseline = 'middle';
    ctx.fillStyle = DIM;
    ctx.fillText('step', 8, HEADER_H / 2);

    const scale = barAreaW / vp.capUs;
    const step = niceStep(110 / scale);
    for (let t = 0; t <= vp.capUs + 1e-9; t += step) {
      const x = BAR_X0 + t * scale;
      if (x > BAR_X0 + barAreaW + 1) break;
      ctx.strokeStyle = BORDER;
      ctx.beginPath();
      ctx.moveTo(x + 0.5, HEADER_H - 8);
      ctx.lineTo(x + 0.5, HEADER_H);
      ctx.stroke();
      ctx.fillStyle = DIM;
      ctx.fillText(formatUs(t), x + 3, HEADER_H / 2);
    }
    ctx.fillStyle = FG;
    ctx.textAlign = 'right';
    ctx.fillText(`cap ${formatUs(vp.capUs)} ⌇`, BAR_X0 + barAreaW, HEADER_H / 2);
    ctx.textAlign = 'left';
    ctx.restore();
  }

  /** Gutter connector between a selected row and its correlation partner. */
  private drawPartnerLink(vp: Viewport, frame: FrameRows, selected: number, partnerRow: number): void {
    if (selected < 0 || partnerRow < 0 || partnerRow === selected) return;
    const sel = frame.rows.find((r) => r.row === selected);
    if (!sel) return;
    const ctx = this.ctx;
    const y1 = sel.y + sel.h / 2;
    const partner = frame.rows.find((r) => r.row === partnerRow);
    const y2 = partner
      ? partner.y + partner.h / 2
      : partnerRow < selected
        ? HEADER_H + 6
        : vp.height - 6;

    ctx.save();
    ctx.strokeStyle = '#ffb43c';
    ctx.fillStyle = '#ffb43c';
    ctx.lineWidth = 2;
    const x = 4;
    ctx.beginPath();
    ctx.moveTo(LABEL_W - 4, y1);
    ctx.lineTo(x, y1);
    ctx.lineTo(x, y2);
    ctx.lineTo(partner ? LABEL_W - 4 : x + 6, y2);
    ctx.stroke();
    const ax = partner ? LABEL_W - 4 : x + 6;
    ctx.beginPath();
    ctx.moveTo(ax, y2);
    ctx.lineTo(ax - 6, y2 - 4);
    ctx.lineTo(ax - 6, y2 + 4);
    ctx.closePath();
    ctx.fill();
    ctx.restore();
  }

  private drawSearchMinimap(vp: Viewport, searchRows: Uint32Array<ArrayBufferLike>): void {
    if (searchRows.length === 0 || vp.rowCount === 0) return;
    const ctx = this.ctx;
    ctx.save();
    ctx.fillStyle = '#ffcc26';
    const areaH = vp.height - HEADER_H;
    for (const s of searchRows) {
      const y = HEADER_H + (s / vp.rowCount) * areaH;
      ctx.fillRect(vp.width - BAR_MARGIN_R + 3, y, 6, 2);
    }
    ctx.restore();
  }

  private ellipsize(s: string, maxPx: number): string {
    const ctx = this.ctx;
    if (ctx.measureText(s).width <= maxPx) return s;
    let lo = 0;
    let hi = s.length;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (ctx.measureText(s.slice(0, mid) + '…').width <= maxPx) lo = mid;
      else hi = mid - 1;
    }
    return s.slice(0, lo) + '…';
  }
}
