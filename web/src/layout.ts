// Shared layout constants for the dense execution-step view (CSS pixels).
export const HEADER_H = 28; // top X-scale strip
export const LABEL_W = 280; // left gutter with step names
export const BAR_X0 = LABEL_W + 8; // bar area start
export const BAR_MARGIN_R = 10; // right margin of the bar area
export const DEFAULT_ROW_H = 16;
export const MIN_ROW_H = 8;
export const MAX_ROW_H = 40;
/// Wait prefix may use at most this fraction of the bar area.
export const MAX_WAIT_FRAC = 0.35;
export const NONE = 0xffffffff; // "no partner" sentinel

// Quad instance flags (must match renderer/gl.ts shader).
export const FLAG_MERGED = 1; // reused as "wait segment" (grey)
export const FLAG_HOVER = 2;
export const FLAG_SELECTED = 4;
export const FLAG_SEARCH = 8;
