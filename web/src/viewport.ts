import { DEFAULT_ROW_H, HEADER_H, MAX_ROW_H, MIN_ROW_H } from './layout';

/** Step-view viewport: Y = execution-step rows, X = capped duration scale. */
export class Viewport {
  /** Fractional row index at the top of the row area. */
  scrollRows = 0;
  rowH = DEFAULT_ROW_H;
  /** X-axis cap: one full bar width == this many microseconds. */
  capUs = 100;

  rowCount = 0;
  width = 0;
  height = 0;

  rowAreaH(): number {
    return Math.max(1, this.height - HEADER_H);
  }

  visibleRowCount(): number {
    return Math.ceil(this.rowAreaH() / this.rowH) + 1;
  }

  firstRow(): number {
    return Math.max(0, Math.floor(this.scrollRows));
  }

  yOfRow(row: number): number {
    return HEADER_H + (row - this.scrollRows) * this.rowH;
  }

  rowAtY(y: number): number {
    const row = Math.floor(this.scrollRows + (y - HEADER_H) / this.rowH);
    return row >= 0 && row < this.rowCount ? row : -1;
  }

  scrollBy(rows: number): void {
    this.scrollRows += rows;
    this.clamp();
  }

  /** Center a row in the viewport. */
  scrollTo(row: number): void {
    this.scrollRows = row - this.rowAreaH() / this.rowH / 2;
    this.clamp();
  }

  /** Change row height, keeping the row under cursor y fixed in place. */
  zoomRowsAt(y: number, factor: number): void {
    const anchor = this.scrollRows + (y - HEADER_H) / this.rowH;
    this.rowH = Math.min(MAX_ROW_H, Math.max(MIN_ROW_H, this.rowH * factor));
    this.scrollRows = anchor - (y - HEADER_H) / this.rowH;
    this.clamp();
  }

  clamp(): void {
    // Allow scrolling until only half a screen of rows remains visible.
    const max = Math.max(0, this.rowCount - this.rowAreaH() / this.rowH / 2);
    this.scrollRows = Math.min(max, Math.max(0, this.scrollRows));
  }
}
