import { createContext, createElement, useCallback, useContext, useEffect, useRef, useState, type ReactNode } from 'react';
import { Store } from '@tauri-apps/plugin-store';
import { invoke } from '@tauri-apps/api/core';
import { isTauri, type ViewMode } from '../utils';

const STORE_PATH = 'settings.json';

function isSimRunUrl(): boolean {
  try {
    return typeof window !== 'undefined' && new URLSearchParams(window.location.search).has('__sim_run');
  } catch {
    return false;
  }
}

/** Resolves the persisted settings store path (`settings.json` in Tauri mode). */
export function resolveStorePath(): string {
  return STORE_PATH;
}

/** Persisted schema version. Migrations must be stepwise and fail closed for future data. */
export const SETTINGS_VERSION = 2;

/** Legal history-window sizes in seconds — the single source of truth for
 *  which `windowSecs` values are accepted. App.tsx builds the TimeRangeSelector
 *  options (labels) from this so validation and the UI can't drift apart. */
export const WINDOW_SECS_OPTIONS = [30, 60, 300, 600, 900, 1800, 3600] as const;

export const LIVE_CADENCE_OPTIONS = [250, 1000, 2000, 5000] as const;

export type LiveCadenceMs = (typeof LIVE_CADENCE_OPTIONS)[number];

const SETTINGS_SAVE_DEBOUNCE_MS = 400;

export interface Settings {
  cardOrder: string[] | null;
  hiddenCardIds: string[];
  sidebarCardOrder: string[] | null;
  viewMode: ViewMode;
  windowSecs: number;
  liveCadenceMs: LiveCadenceMs;
  minimizeToTray: boolean;
}

const DEFAULTS: Settings = {
  cardOrder: null,
  hiddenCardIds: [],
  sidebarCardOrder: null,
  viewMode: 'default',
  windowSecs: 60,
  liveCadenceMs: 250,
  minimizeToTray: true,
};

const VIEW_MODES: ViewMode[] = ['default', 'tile', 'list'];

export class FutureSettingsVersionError extends Error {
  constructor(public readonly version: number) {
    super(`Settings file version ${version} is newer than this app supports (${SETTINGS_VERSION}).`);
    this.name = 'FutureSettingsVersionError';
  }
}

/**
 * Read/migrate the complete persisted object. Version 0 means the legacy
 * write-only format; version 1 is accepted as the previous known shape; the
 * current version is validated field-by-field. A future version is never
 * downgraded or overwritten.
 */
export function migratePersistedSettings(raw: Record<string, unknown>): Settings {
  const rawVersion = raw.settingsVersion;
  const version = rawVersion === undefined ? 0 : Number(rawVersion);
  if (!Number.isInteger(version) || version < 0) {
    console.warn('[useSettings] invalid settingsVersion; treating file as legacy v0');
  } else if (version > SETTINGS_VERSION) {
    throw new FutureSettingsVersionError(version);
  }
  return {
    cardOrder: validateField('cardOrder', raw.cardOrder),
    hiddenCardIds: validateField('hiddenCardIds', raw.hiddenCardIds),
    sidebarCardOrder: validateField('sidebarCardOrder', raw.sidebarCardOrder),
    viewMode: validateField('viewMode', raw.viewMode),
    windowSecs: validateField('windowSecs', raw.windowSecs),
    liveCadenceMs: validateField('liveCadenceMs', raw.liveCadenceMs),
    minimizeToTray: validateField('minimizeToTray', raw.minimizeToTray),
  };
}

function isStringArray(value: unknown): value is string[] {
  return Array.isArray(value) && value.every((v) => typeof v === 'string');
}

/**
 * Validates one persisted field's shape/type, falling back to its compiled-in
 * default when invalid so one corrupt/stale field can't break the whole load.
 * A missing (`undefined`) value is the normal first-run case, not a warning.
 */
function validateField<K extends keyof Settings>(key: K, value: unknown): Settings[K] {
  if (value === undefined) return DEFAULTS[key];
  switch (key) {
    case 'cardOrder':
    case 'sidebarCardOrder':
      if (value === null || isStringArray(value)) return value as Settings[K];
      break;
    case 'hiddenCardIds':
      if (isStringArray(value)) return value as Settings[K];
      break;
    case 'viewMode':
      if (typeof value === 'string' && VIEW_MODES.includes(value as ViewMode)) {
        return value as Settings[K];
      }
      break;
    case 'windowSecs':
      // Only the legal TimeRangeSelector sizes are accepted; anything else
      // (e.g. a stale/hand-edited value) falls back to the default instead of
      // producing a chart window the UI can't represent.
      if (
        typeof value === 'number' &&
        (WINDOW_SECS_OPTIONS as readonly number[]).includes(value)
      ) {
        return value as Settings[K];
      }
      break;
    case 'liveCadenceMs':
      if (
        typeof value === 'number' &&
        (LIVE_CADENCE_OPTIONS as readonly number[]).includes(value)
      ) {
        return value as Settings[K];
      }
      break;
    case 'minimizeToTray':
      if (typeof value === 'boolean') return value as Settings[K];
      break;
  }
  console.warn(`[useSettings] invalid persisted value for "${key}", falling back to default`);
  return DEFAULTS[key];
}

export interface SettingsContextValue {
  settings: Settings;
  /** True once the initial load settled (defaults or persisted values). */
  loaded: boolean;
  /** Set when the plugin-store load rejects; the app renders a fatal state. */
  error: string | null;
  /** Set when a save() call fails to persist; the app shows a non-fatal banner. */
  saveError: string | null;
  /** Dismiss the non-fatal save error banner. */
  dismissSaveError: () => void;
  /** Persist a partial settings patch (no-op in the browser unless __sim_run is active). */
  save: (patch: Partial<Settings>) => Promise<void>;
}

const SettingsContext = createContext<SettingsContextValue | null>(null);

/**
 * The provider-less settings engine: a full standalone settings state with its
 * own load effect and save queue. This is `SettingsProvider`'s implementation
 * and the seam unit tests use to pin settings behavior without mounting the
 * provider. The app never calls it directly.
 */
export function useSettingsState(): SettingsContextValue {
  const [settings, setSettings] = useState<Settings>(DEFAULTS);
  const [store, setStore] = useState<Store | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const saveQueue = useRef(Promise.resolve());
  const storeRef = useRef<Store | null>(null);
  const saveTimerRef = useRef<number | null>(null);
  const cancelledRef = useRef(false);

  const flushDiskSave = useCallback((): Promise<void> => {
    if (saveTimerRef.current !== null) {
      window.clearTimeout(saveTimerRef.current);
      saveTimerRef.current = null;
    }
    const activeStore = storeRef.current;
    if (!activeStore) return Promise.resolve();
    const queuedFlush = saveQueue.current
      .catch(() => undefined)
      .then(async () => {
        try {
          await activeStore.save();
          if (!cancelledRef.current) setSaveError(null);
        } catch (err) {
          const msg = err instanceof Error ? err.message : String(err);
          console.warn('[useSettings] failed to flush settings:', msg);
          if (!cancelledRef.current) setSaveError(msg);
        }
      });
    saveQueue.current = queuedFlush.then(() => undefined, () => undefined);
    return queuedFlush;
  }, []);

  const scheduleDiskSave = useCallback(() => {
    if (saveTimerRef.current !== null) {
      window.clearTimeout(saveTimerRef.current);
    }
    saveTimerRef.current = window.setTimeout(() => {
      saveTimerRef.current = null;
      void flushDiskSave();
    }, SETTINGS_SAVE_DEBOUNCE_MS);
  }, [flushDiskSave]);

  useEffect(() => {
    cancelledRef.current = false;
    const onPageHide = () => {
      if (saveTimerRef.current !== null) {
        void flushDiskSave();
      }
    };
    const onVisibilityChange = () => {
      if (document.visibilityState === 'hidden' && saveTimerRef.current !== null) {
        void flushDiskSave();
      }
    };
    if (typeof window !== 'undefined') {
      window.addEventListener('pagehide', onPageHide);
    }
    if (typeof document !== 'undefined') {
      document.addEventListener('visibilitychange', onVisibilityChange);
    }
    return () => {
      cancelledRef.current = true;
      if (typeof window !== 'undefined') {
        window.removeEventListener('pagehide', onPageHide);
      }
      if (typeof document !== 'undefined') {
        document.removeEventListener('visibilitychange', onVisibilityChange);
      }
      if (saveTimerRef.current !== null) {
        void flushDiskSave();
      }
    };
  }, [flushDiskSave]);

  useEffect(() => {
    let cancelled = false;
    const dispose = () => { cancelled = true; };
    if (!isTauri()) {
      if (isSimRunUrl()) {
        // Mock-mode persistence journeys run against the bridge's per-run
        // localStorage shim so settings round-trip across reloads. Call
        // getSimBackend() before getSimHandle() so window.__SIM__ is ready
        // regardless of hook mount order.
        void import('../sim/mockBackend')
          .then(({ getSimBackend, getSimHandle }) => {
            if (cancelled) return;
            getSimBackend();
            const sim = getSimHandle();
            if (!sim) {
              setLoaded(true);
              return;
            }
            return sim.settings.load().then((entries) => {
              if (cancelled) return;
              const migrated = migratePersistedSettings(entries);
              sim.backend.setLiveCadence(migrated.liveCadenceMs);
              setSettings(migrated);
              setLoaded(true);
            });
          })
          .catch((err) => {
            if (cancelled) return;
            setError(err instanceof Error ? err.message : String(err));
          });
        return dispose;
      }
      setLoaded(true);
      return;
    }
    (async () => {
      try {
        const s = await Store.load(resolveStorePath());
        if (cancelled) return;
        // Read the schema marker first. Do not set the store reference until
        // migration succeeds, so a future-version file cannot be overwritten
        // by a later save from this process.
        const settingsVersion = await s.get<unknown>('settingsVersion');
        const [cardOrder, hiddenCardIds, sidebarCardOrder, viewMode, windowSecs, liveCadenceMs, minimizeToTray] = await Promise.all([
          s.get<string[]>('cardOrder'),
          s.get<string[]>('hiddenCardIds'),
          s.get<string[]>('sidebarCardOrder'),
          s.get<ViewMode>('viewMode'),
          s.get<number>('windowSecs'),
          s.get<number>('liveCadenceMs'),
          s.get<boolean>('minimizeToTray'),
        ]);
        const migrated = migratePersistedSettings({
          settingsVersion,
          cardOrder,
          hiddenCardIds,
          sidebarCardOrder,
          viewMode,
          windowSecs,
          liveCadenceMs,
          minimizeToTray,
        });
        if (cancelled) return;
        storeRef.current = s;
        setStore(s);
        setSettings(migrated);
        setLoaded(true);
      } catch (err) {
        if (cancelled) return;
        setError(err instanceof Error ? err.message : String(err));
      }
    })();
    return dispose;
  }, []);

  useEffect(() => {
    if (!isTauri() || !loaded) return;
    void invoke('set_minimize_to_tray', { enabled: settings.minimizeToTray }).catch(() => undefined);
  }, [loaded, settings.minimizeToTray]);

  useEffect(() => {
    if (!loaded) return;
    if (isTauri()) {
      void invoke('set_live_cadence', { cadenceMs: settings.liveCadenceMs }).catch(() => undefined);
    } else if (typeof window !== 'undefined' && window.__SIM__) {
      window.__SIM__.backend.setLiveCadence(settings.liveCadenceMs);
    }
  }, [loaded, settings.liveCadenceMs]);

  const dismissSaveError = useCallback(() => setSaveError(null), []);

  const save = useCallback(async (patch: Partial<Settings>) => {
    setSettings((prev) => ({ ...prev, ...patch }));
    if (!isTauri() && typeof patch.liveCadenceMs === 'number' && typeof window !== 'undefined' && window.__SIM__) {
      window.__SIM__.backend.setLiveCadence(patch.liveCadenceMs);
    }
    const simActive = !store && !isTauri() && isSimRunUrl();
    if (!store && !simActive) return;

    const persist = async () => {
      try {
        if (store) {
          for (const [key, value] of Object.entries(patch)) await store.set(key, value);
          await store.set('settingsVersion', SETTINGS_VERSION);
          scheduleDiskSave();
        } else if (simActive) {
          const { getSimBackend, getSimHandle } = await import('../sim/mockBackend');
          getSimBackend();
          const sim = getSimHandle();
          if (sim) {
            if (typeof patch.minimizeToTray === 'boolean') {
              sim.backend.setMinimizeToTray(patch.minimizeToTray);
            }
            if (typeof patch.liveCadenceMs === 'number') {
              sim.backend.setLiveCadence(patch.liveCadenceMs);
            }
            await sim.settings.save({ ...patch, settingsVersion: SETTINGS_VERSION });
          }
          if (!cancelledRef.current) setSaveError(null);
        }
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        console.warn('[useSettings] failed to persist settings:', msg);
        if (!cancelledRef.current) setSaveError(msg);
      }
    };

    // Serialize saves so rapid drag/toggle operations cannot interleave store
    // writes. React state still updates immediately for responsive UI.
    const queued = saveQueue.current.catch(() => undefined).then(persist);
    saveQueue.current = queued.then(() => undefined, () => undefined);
    await queued;
  }, [store, scheduleDiskSave]);

  return { settings, save, loaded, error, saveError, dismissSaveError };
}

/** Provides the app-wide settings instance to every `useSettings()` consumer. */
export function SettingsProvider({ children }: { children: ReactNode }) {
  const value = useSettingsState();
  // createElement (not JSX) because this file is a .ts hook module, not .tsx.
  return createElement(SettingsContext.Provider, { value }, children);
}

/**
 * App-wide settings from the single `SettingsProvider` mounted in `main.tsx`.
 *
 * Throws without a provider, on purpose. The previous implementation fell
 * back to a fresh `useSettingsState()` after an early return — a
 * `rules-of-hooks` violation: the hook count differed between renders with
 * and without a provider, so a consumer that ever rendered both ways would
 * silently corrupt hook order. The `react/rules-of-hooks` gate now enforces
 * this; failing loudly at the call site is the contract.
 */
export function useSettings(): SettingsContextValue {
  const context = useContext(SettingsContext);
  if (!context) {
    throw new Error('useSettings requires a <SettingsProvider> ancestor (mounted once in main.tsx)');
  }
  return context;
}
