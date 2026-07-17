import type { Viewport } from './viewport';

export interface InteractCallbacks {
  onViewChange(): void;
  /** rowH or capUs changed — shared across panes in A/B mode. */
  onSharedChange(): void;
  onHover(row: number, clientX: number, clientY: number): void;
  onClick(row: number): void;
}

export function attachInteraction(
  canvas: HTMLCanvasElement,
  vp: Viewport,
  cb: InteractCallbacks,
): void {
  let dragging = false;
  let moved = false;
  let lastY = 0;

  canvas.addEventListener('wheel', (e) => {
    e.preventDefault();
    const rect = canvas.getBoundingClientRect();
    if (e.ctrlKey || e.metaKey) {
      // Row-density zoom around the cursor.
      vp.zoomRowsAt(e.clientY - rect.top, Math.exp(-e.deltaY * 0.002));
      cb.onSharedChange();
    } else if (e.shiftKey) {
      // X-axis cap zoom: shift+wheel up = tighter cap (more resolution).
      vp.capUs = Math.min(60_000_000, Math.max(0.5, vp.capUs * Math.exp(e.deltaY * 0.0015)));
      cb.onSharedChange();
    } else {
      vp.scrollBy(e.deltaY / vp.rowH);
      cb.onViewChange();
    }
  }, { passive: false });

  canvas.addEventListener('pointerdown', (e) => {
    dragging = true;
    moved = false;
    lastY = e.clientY;
    canvas.setPointerCapture(e.pointerId);
  });

  canvas.addEventListener('pointermove', (e) => {
    const rect = canvas.getBoundingClientRect();
    if (dragging) {
      const dy = e.clientY - lastY;
      if (Math.abs(dy) > 2) moved = true;
      lastY = e.clientY;
      vp.scrollBy(-dy / vp.rowH);
      cb.onViewChange();
    } else {
      const step = vp.rowAtY(e.clientY - rect.top);
      cb.onHover(step, e.clientX - rect.left, e.clientY - rect.top);
    }
  });

  canvas.addEventListener('pointerup', (e) => {
    canvas.releasePointerCapture(e.pointerId);
    dragging = false;
    if (!moved) {
      const rect = canvas.getBoundingClientRect();
      cb.onClick(vp.rowAtY(e.clientY - rect.top));
    }
  });

  canvas.addEventListener('pointerleave', () => {
    if (!dragging) cb.onHover(-1, 0, 0);
  });
}
