import type { TraceHandle } from './wasm-pkg/kork_wasm';

export interface RowSlice {
  start: number;
  count: number;
  /** [dur, wait] per row. */
  times: Float64Array;
  /** [kind, nameId, catKind, count, step] per row. */
  meta: Uint32Array;
}

export const ROW_STEP = 0;
export const ROW_GROUP = 1;
export const ROW_SECTION = 2;

export const KIND_CPU = 0;
export const KIND_RUNTIME = 1;
export const KIND_GPU = 2;

export const NO_STEP = 0xffffffff;

/** Thin typed wrapper over the wasm TraceHandle for the row view. */
export class RowModel {
  names: string[];
  rowCount: number;
  /** [p50, p95, p99, max] of step durations (µs). */
  stats: Float64Array;

  constructor(
    public handle: TraceHandle,
    public sourceName: string,
  ) {
    this.names = handle.names();
    this.stats = handle.stepStats();
    this.rowCount = handle.rowCount();
  }

  /** Rebuild rows after a sort/group change. */
  setView(sort: number, group: boolean): void {
    this.handle.setView(sort, group);
    this.rowCount = this.handle.rowCount();
  }

  slice(start: number, count: number): RowSlice {
    const clamped = Math.max(0, Math.min(count, this.rowCount - start));
    return {
      start,
      count: clamped,
      times: this.handle.rowSliceTimes(start, clamped),
      meta: this.handle.rowSliceMeta(start, clamped),
    };
  }

  timeSpan(): number {
    return this.handle.timeSpan();
  }
}
