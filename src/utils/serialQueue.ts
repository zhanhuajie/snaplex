export interface SerialLatestQueue<T> {
  /**
   * Queue `item` (superseding any unstarted older queued item) and return a Promise
   * that resolves only after `item` (or a newer superseding item) has finished running.
   */
  enqueue(item: T): Promise<boolean>;
  /** Wait until all in-flight and pending items have completed. */
  drain(): Promise<void>;
  /** Drop any unstarted pending item (optionally only when `predicate(item)` is true). */
  clearPending(predicate?: (item: T) => boolean): void;
  /** True when an item is either running or waiting to run. */
  isBusy(): boolean;
  /** Inspect the unstarted pending item, if any. */
  peekPending(): T | null;
}

interface PendingEntry<T> {
  item: T;
  waiters: Array<(ok: boolean) => void>;
}

/**
 * Create a single-flight, latest-wins async queue with zero microtask window between
 * finishing the last iteration and clearing `inFlight`.
 */
export function createSerialLatestQueue<T>(
  worker: (item: T) => Promise<boolean>
): SerialLatestQueue<T> {
  let pending: PendingEntry<T> | null = null;
  let inFlight: Promise<void> | null = null;

  const startLoop = (): void => {
    if (inFlight !== null || pending === null) {
      return;
    }

    let resolveInFlight!: () => void;
    inFlight = new Promise<void>((resolve) => {
      resolveInFlight = resolve;
    });

    void (async (): Promise<void> => {
      try {
        while (pending !== null) {
          const entry = pending;
          pending = null;
          let stepOk = false;
          try {
            stepOk = Boolean(await worker(entry.item));
          } catch {
            stepOk = false;
          }
          for (const resolve of entry.waiters) {
            resolve(stepOk);
          }
        }
      } finally {
        inFlight = null;
        resolveInFlight();
      }
    })();
  };

  return {
    enqueue(item: T): Promise<boolean> {
      const promise = new Promise<boolean>((resolve) => {
        if (pending !== null) {
          pending = {
            item,
            waiters: [...pending.waiters, resolve],
          };
        } else {
          pending = {
            item,
            waiters: [resolve],
          };
        }
      });
      startLoop();
      return promise;
    },
    async drain(): Promise<void> {
      while (pending !== null || inFlight !== null) {
        if (inFlight !== null) {
          await inFlight;
        } else {
          startLoop();
        }
      }
    },
    clearPending(predicate?: (item: T) => boolean): void {
      const current = pending;
      if (current !== null && (!predicate || predicate(current.item)) && pending === current) {
        pending = null;
        for (const resolve of current.waiters) {
          resolve(false);
        }
      }
    },
    isBusy(): boolean {
      return pending !== null || inFlight !== null;
    },
    peekPending(): T | null {
      return pending !== null ? pending.item : null;
    },
  };
}
