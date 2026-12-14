export class BoundedCache<T> {
  #entries = new Map<string, { value: T; bytes: number }>();
  #totalBytes = 0;
  readonly #maxEntries: number;
  readonly #maxBytes: number;
  readonly #sizeOf: (value: T) => number;

  constructor(
    maxEntries: number,
    maxBytes: number,
    sizeOf: (value: T) => number,
  ) {
    this.#maxEntries = Math.max(0, maxEntries);
    this.#maxBytes = Math.max(0, maxBytes);
    this.#sizeOf = sizeOf;
  }

  get size(): number {
    return this.#entries.size;
  }

  get totalBytes(): number {
    return this.#totalBytes;
  }

  has(key: string): boolean {
    return this.#entries.has(key);
  }

  get(key: string): T | undefined {
    const existing = this.#entries.get(key);
    if (!existing) return undefined;
    this.#entries.delete(key);
    this.#entries.set(key, existing);
    return existing.value;
  }

  set(key: string, value: T): void {
    const existing = this.#entries.get(key);
    if (existing) {
      this.#totalBytes -= existing.bytes;
      this.#entries.delete(key);
    }

    const bytes = Math.max(0, this.#sizeOf(value));
    if (this.#maxEntries === 0 || (this.#maxBytes > 0 && bytes > this.#maxBytes)) {
      return;
    }

    this.#entries.set(key, { value, bytes });
    this.#totalBytes += bytes;
    this.#evict();
  }

  delete(key: string): boolean {
    const existing = this.#entries.get(key);
    if (!existing) return false;
    this.#totalBytes -= existing.bytes;
    return this.#entries.delete(key);
  }

  clear(): void {
    this.#entries.clear();
    this.#totalBytes = 0;
  }

  keys(): string[] {
    return Array.from(this.#entries.keys());
  }

  #evict(): void {
    for (const [oldestKey, oldest] of this.#entries) {
      const overEntries = this.#entries.size > this.#maxEntries;
      const overBytes = this.#maxBytes > 0 && this.#totalBytes > this.#maxBytes;
      if (!overEntries && !overBytes) break;
      this.#entries.delete(oldestKey);
      this.#totalBytes -= oldest.bytes;
    }
  }
}

export function estimateBytes(text: string | null | undefined): number {
  return text ? text.length * 2 : 0;
}
