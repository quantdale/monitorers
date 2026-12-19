// @dnd-kit — modern accessible drag-and-drop library for React.
// Why not react-beautiful-dnd: it is deprecated and unmaintained.
// Three packages used:
//   @dnd-kit/core      — the drag engine (sensors, collision detection, DndContext)
//   @dnd-kit/sortable  — list/grid reordering preset (useSortable, SortableContext, arrayMove)
//   @dnd-kit/utilities — CSS transform helpers (CSS.Transform.toString)

export type ViewMode = 'default' | 'tile' | 'list';
import type { MetricValue } from './types/metrics';

/** True when running inside the Tauri shell (vs. a plain browser/mock-data context). */
export function isTauri(): boolean {
  return typeof window !== 'undefined' && typeof (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__ !== 'undefined';
}

/** Normalizes a hardware display name into a lowercase snake_case slug. */
export function slugifyKey(name: string): string {
  return name.toLowerCase().replace(/[^a-z0-9]+/g, '_').replace(/^_|_$/g, '');
}

/**
 * Returns min and max of a history slice.
 * Computed from the current windowed slice (what the user can see on the graph),
 * not the full 3600-point buffer — so min/max reflects what is visible.
 */
export function historyMinMax(history: MetricValue[]): { min: number; max: number } {
  let min = Number.POSITIVE_INFINITY;
  let max = Number.NEGATIVE_INFINITY;
  let found = false;
  for (let i = 0; i < history.length; i += 1) {
    const value = history[i];
    if (typeof value === 'number' && Number.isFinite(value)) {
      if (value < min) min = value;
      if (value > max) max = value;
      found = true;
    }
  }
  return found ? { min, max } : { min: 0, max: 0 };
}

