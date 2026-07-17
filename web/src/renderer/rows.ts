import type { RowSlice } from '../trace';
import { ROW_SECTION } from '../trace';
import type { Viewport } from '../viewport';
import { FLOATS_PER_INSTANCE } from './gl';
import {
  BAR_MARGIN_R,
  BAR_X0,
  FLAG_HOVER,
  FLAG_MERGED,
  FLAG_SEARCH,
  FLAG_SELECTED,
  NONE,
} from '../layout';

export interface RowGeom {
  row: number;
  y: number;
  h: number;
  kind: number; // ROW_STEP | ROW_GROUP | ROW_SECTION
  barW: number;
  truncated: boolean;
  waitX: number;
  waitW: number;
  waitTruncated: boolean;
  nameId: number;
  catKind: number;
  count: number;
  step: number; // -1 for section rows
  dur: number;
  wait: number;
}

export interface FrameRows {
  data: Float32Array;
  count: number;
  rows: RowGeom[];
  barAreaW: number;
}

let scratch = new Float32Array(2048 * FLOATS_PER_INSTANCE);

/**
 * Row slice -> GL instances + overlay geometry. Bars are left-aligned at
 * BAR_X0 so durations compare directly; the wait segment trails the bar.
 */
export function buildFrameRows(
  vp: Viewport,
  slice: RowSlice,
  selected: number,
  hovered: number,
  searchHits: Set<number>,
): FrameRows {
  const barAreaW = Math.max(40, vp.width - BAR_X0 - BAR_MARGIN_R);
  const scale = barAreaW / vp.capUs;
  const rows: RowGeom[] = [];
  const need = slice.count * 2 * FLOATS_PER_INSTANCE;
  if (scratch.length < need) scratch = new Float32Array(need * 2);
  let count = 0;

  const push = (x: number, y: number, w: number, h: number, seed: number, flags: number) => {
    const o = count * FLOATS_PER_INSTANCE;
    scratch[o] = x;
    scratch[o + 1] = y;
    scratch[o + 2] = w;
    scratch[o + 3] = h;
    scratch[o + 4] = seed;
    scratch[o + 5] = flags;
    count++;
  };

  for (let i = 0; i < slice.count; i++) {
    const row = slice.start + i;
    const y = vp.yOfRow(row);
    const h = Math.max(3, vp.rowH - 4);
    if (y + h < 0 || y > vp.height) continue;

    const dur = slice.times[i * 2];
    const wait = slice.times[i * 2 + 1];
    const kind = slice.meta[i * 5];
    const nameId = slice.meta[i * 5 + 1];
    const catKind = slice.meta[i * 5 + 2];
    const nSteps = slice.meta[i * 5 + 3];
    const step = slice.meta[i * 5 + 4];

    if (kind === ROW_SECTION) {
      rows.push({
        row, y, h, kind,
        barW: 0, truncated: false, waitX: 0, waitW: 0, waitTruncated: false,
        nameId, catKind, count: nSteps, step: -1, dur, wait,
      });
      continue;
    }

    let flags = 0;
    if (row === selected) flags |= FLAG_SELECTED;
    if (row === hovered) flags |= FLAG_HOVER;
    if (searchHits.has(row)) flags |= FLAG_SEARCH;

    // Duration bar, left-aligned for direct comparison.
    const rawBarW = Math.max(dur * scale, 1.5);
    const truncated = rawBarW > barAreaW;
    const barW = Math.min(rawBarW, barAreaW);
    push(BAR_X0, y, barW, h, nameId, flags);

    // Trailing wait segment in whatever room remains.
    const room = barAreaW - barW;
    const rawWaitW = wait * scale;
    const waitTruncated = wait > 0 && (truncated || rawWaitW > room);
    const waitW = truncated ? 0 : Math.min(rawWaitW, room);
    const waitX = BAR_X0 + barW;
    if (waitW > 0.5) push(waitX, y + h * 0.3, waitW, h * 0.4, 0, FLAG_MERGED | flags);

    rows.push({
      row, y, h, kind,
      barW, truncated, waitX, waitW, waitTruncated,
      nameId, catKind, count: nSteps, step: step === NONE ? -1 : step, dur, wait,
    });
  }
  return { data: scratch, count, rows, barAreaW };
}
