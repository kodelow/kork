export class SearchPanel {
  private input = document.getElementById('search-input') as HTMLInputElement;
  private count = document.getElementById('search-count') as HTMLElement;
  private prev = document.getElementById('search-prev') as HTMLButtonElement;
  private next = document.getElementById('search-next') as HTMLButtonElement;

  hits: Uint32Array<ArrayBufferLike> = new Uint32Array(0);
  cursor = -1;

  constructor(
    private run: (needle: string) => Uint32Array<ArrayBufferLike>,
    private onHits: () => void,
    private onJump: (row: number) => void,
  ) {
    let debounce = 0;
    this.input.addEventListener('input', () => {
      window.clearTimeout(debounce);
      debounce = window.setTimeout(() => this.refresh(), 150);
    });
    this.input.addEventListener('keydown', (e) => {
      if (e.key === 'Enter') this.step(e.shiftKey ? -1 : 1);
    });
    this.prev.onclick = () => this.step(-1);
    this.next.onclick = () => this.step(1);
  }

  enable(): void {
    this.input.disabled = false;
    this.refresh();
  }

  needle(): string {
    return this.input.value.trim();
  }

  /** Programmatically set the query (e.g. from the stats panel) and run it. */
  set(needle: string): void {
    this.input.value = needle;
    this.refresh();
  }

  reset(): void {
    this.hits = new Uint32Array(0);
    this.cursor = -1;
    this.updateUi();
    this.onHits();
  }

  /** Re-run the current query (also after a layout-mode switch invalidates indices). */
  refresh(): void {
    this.hits = this.run(this.input.value.trim());
    this.cursor = -1;
    this.updateUi();
    this.onHits();
    if (this.hits.length > 0) this.step(1);
  }

  private step(dir: number): void {
    if (this.hits.length === 0) return;
    this.cursor = (this.cursor + dir + this.hits.length) % this.hits.length;
    this.updateUi();
    this.onJump(this.hits[this.cursor]);
  }

  private updateUi(): void {
    const n = this.hits.length;
    this.count.textContent =
      this.input.value.trim() === '' ? '' : n === 0 ? '0 hits' : `${this.cursor + 1}/${n}`;
    this.prev.disabled = this.next.disabled = n === 0;
  }
}
