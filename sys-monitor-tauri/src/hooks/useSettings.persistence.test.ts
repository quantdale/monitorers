import React, { act } from 'react';
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { createRoot, type Root } from 'react-dom/client';

// Fakes @tauri-apps/plugin-store with an in-memory map keyed by store path,
// shared across Store.load() calls — models real on-disk persistence so a
// second "app restart" (a fresh useSettings mount that calls Store.load again)
// observes values written by an earlier mount, without touching the filesystem.
const saveCalls: string[] = [];

vi.mock('@tauri-apps/plugin-store', () => {
  const backing = new Map<string, Map<string, unknown>>();
  let deferredFirstLoad = false;
  let resolveDeferredLoad: (() => void) | null = null;

  class FakeStore {
    constructor(private path: string) {
      if (!backing.has(path)) backing.set(path, new Map());
    }
    static async load(path: string): Promise<FakeStore> {
      if (deferredFirstLoad) {
        deferredFirstLoad = false;
        await new Promise<void>((resolve) => {
          resolveDeferredLoad = resolve;
        });
      }
      return new FakeStore(path);
    }
    static deferNextLoad(): void {
      deferredFirstLoad = true;
      resolveDeferredLoad = null;
    }
    static resolveDeferredLoad(): void {
      resolveDeferredLoad?.();
      resolveDeferredLoad = null;
    }
    async get<T>(key: string): Promise<T | undefined> {
      return backing.get(this.path)!.get(key) as T | undefined;
    }
    async set(key: string, value: unknown): Promise<void> {
      backing.get(this.path)!.set(key, value);
    }
    async save(): Promise<void> {
      saveCalls.push(this.path);
    }
  }

  return { Store: FakeStore };
});

// The standalone harness pins the provider-less engine (what SettingsProvider
// mounts); the shared-instance describe below drives useSettings() through a
// real SettingsProvider.
import { Store } from '@tauri-apps/plugin-store';
import { useSettings, useSettingsState, SettingsProvider } from './useSettings';

interface RenderResult {
  result: () => ReturnType<typeof useSettingsState>;
  unmount: () => void;
}

function renderUseSettings(strictMode = false): RenderResult {
  let hookValue: ReturnType<typeof useSettingsState> | undefined;
  const container = document.createElement('div');
  let root: Root;

  function TestComponent() {
    hookValue = useSettingsState();
    return null;
  }

  act(() => {
    root = createRoot(container);
    const component = React.createElement(TestComponent);
    root.render(strictMode ? React.createElement(React.StrictMode, null, component) : component);
  });

  return {
    result: () => {
      if (!hookValue) throw new Error('Hook value not initialized');
      return hookValue;
    },
    unmount: () => {
      act(() => root.unmount());
    },
  };
}

describe('useSettings persistence across restart (4.3)', () => {
  beforeEach(() => {
    (window as unknown as { __TAURI_INTERNALS__?: { invoke: () => Promise<null> } }).__TAURI_INTERNALS__ = { invoke: async () => null };
  });

  afterEach(() => {
    delete (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
  });

  it('ignores an obsolete StrictMode load after the active settings have been edited', async () => {
    (Store as unknown as { deferNextLoad: () => void }).deferNextLoad();
    const current = renderUseSettings(true);
    await act(async () => { for (let i = 0; i < 8; i++) await Promise.resolve(); });
    expect(current.result().loaded).toBe(true);
    await act(async () => { await current.result().save({ windowSecs: 300 }); });
    await act(async () => {
      (Store as unknown as { resolveDeferredLoad: () => void }).resolveDeferredLoad();
      for (let i = 0; i < 8; i++) await Promise.resolve();
    });
    expect(current.result().settings.windowSecs).toBe(300);
    current.unmount();
  });

  it('syncs minimizeToTray and liveCadenceMs to the Tauri backend on load and on change', async () => {
    const invokeSpy = vi.fn().mockResolvedValue(null);
    (window as unknown as { __TAURI_INTERNALS__: { invoke: typeof invokeSpy } }).__TAURI_INTERNALS__ = {
      invoke: invokeSpy,
    };
    const hook = renderUseSettings();
    await act(async () => {
      for (let i = 0; i < 6; i += 1) await Promise.resolve();
    });
    expect(invokeSpy.mock.calls.some(
      ([cmd, payload]) => cmd === 'set_minimize_to_tray' && (payload as { enabled?: boolean })?.enabled === true,
    )).toBe(true);
    expect(invokeSpy.mock.calls.some(
      ([cmd, payload]) => cmd === 'set_live_cadence' && (payload as { cadenceMs?: number })?.cadenceMs === 250,
    )).toBe(true);

    await act(async () => {
      await hook.result().save({ minimizeToTray: false, liveCadenceMs: 2000 });
      for (let i = 0; i < 4; i += 1) await Promise.resolve();
    });
    expect(invokeSpy.mock.calls.some(
      ([cmd, payload]) => cmd === 'set_minimize_to_tray' && (payload as { enabled?: boolean })?.enabled === false,
    )).toBe(true);
    expect(invokeSpy.mock.calls.some(
      ([cmd, payload]) => cmd === 'set_live_cadence' && (payload as { cadenceMs?: number })?.cadenceMs === 2000,
    )).toBe(true);
    hook.unmount();
  });

  it('debounces store.save() disk flushes across rapid edits and flushes on pagehide/unmount', async () => {
    vi.useFakeTimers();
    saveCalls.length = 0;
    const hook = renderUseSettings();
    try {
      await act(async () => {
        for (let i = 0; i < 6; i += 1) await Promise.resolve();
      });

      await act(async () => {
        await hook.result().save({ windowSecs: 300 });
        await hook.result().save({ windowSecs: 900 });
        await hook.result().save({ liveCadenceMs: 1000 });
      });
      // store.set ran immediately, while store.save() waits for the 400 ms debounce.
      expect(saveCalls).toHaveLength(0);

      await act(async () => {
        await vi.advanceTimersByTimeAsync(400);
      });
      expect(saveCalls).toHaveLength(1);

      // pagehide flushes a pending debounced save immediately.
      await act(async () => {
        await hook.result().save({ liveCadenceMs: 5000 });
      });
      expect(saveCalls).toHaveLength(1);
      await act(async () => {
        window.dispatchEvent(new Event('pagehide'));
        for (let i = 0; i < 4; i += 1) await Promise.resolve();
      });
      expect(saveCalls).toHaveLength(2);
    } finally {
      hook.unmount();
      expect(vi.getTimerCount()).toBe(0);
      vi.useRealTimers();
    }
  });

  it('coalesces a Reset patch mid-debounce into a single store.save() and syncs set_live_cadence(250)', async () => {
    vi.useFakeTimers();
    saveCalls.length = 0;
    const invokeSpy = vi.fn().mockResolvedValue(null);
    (window as unknown as { __TAURI_INTERNALS__: { invoke: typeof invokeSpy } }).__TAURI_INTERNALS__ = {
      invoke: invokeSpy,
    };
    const hook = renderUseSettings();
    try {
      await act(async () => {
        for (let i = 0; i < 6; i += 1) await Promise.resolve();
      });

      await act(async () => {
        await hook.result().save({ liveCadenceMs: 5000 });
      });
      expect(saveCalls).toHaveLength(0);

      await act(async () => {
        await vi.advanceTimersByTimeAsync(200);
        await hook.result().save({
          cardOrder: null,
          hiddenCardIds: [],
          sidebarCardOrder: null,
          viewMode: 'default',
          windowSecs: 60,
          liveCadenceMs: 250,
        });
      });
      expect(saveCalls).toHaveLength(0);

      await act(async () => {
        await vi.advanceTimersByTimeAsync(400);
      });
      expect(saveCalls).toHaveLength(1);
      expect(hook.result().settings.liveCadenceMs).toBe(250);
      expect(invokeSpy.mock.calls.at(-1)?.slice(0, 2)).toEqual(['set_live_cadence', { cadenceMs: 250 }]);
    } finally {
      hook.unmount();
      expect(vi.getTimerCount()).toBe(0);
      vi.useRealTimers();
    }
  });

  it('a fresh useSettings load from the same store returns previously saved non-default values', async () => {
    const first = renderUseSettings();
    // Wait for the initial async Store.load() effect to resolve.
    await act(async () => {
      await Promise.resolve();
    });

    await act(async () => {
      await first.result().save({ windowSecs: 1800, viewMode: 'tile' });
    });
    expect(first.result().settings.windowSecs).toBe(1800);
    first.unmount();

    // Simulates an app restart: a brand-new hook instance, new Store.load()
    // call, same backing path.
    const second = renderUseSettings();
    await act(async () => {
      await Promise.resolve();
    });

    expect(second.result().settings.windowSecs).toBe(1800);
    expect(second.result().settings.viewMode).toBe('tile');
    second.unmount();
  });
});

describe('SettingsProvider — one shared instance for all consumers', () => {
  beforeEach(() => {
    (window as unknown as { __TAURI_INTERNALS__?: { invoke: () => Promise<null> } }).__TAURI_INTERNALS__ = { invoke: async () => null };
  });

  afterEach(() => {
    delete (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
  });

  it('a save through one consumer is immediately visible to another (single store instance)', async () => {
    const consumers: Record<string, ReturnType<typeof useSettings>> = {};
    const container = document.createElement('div');
    let root: Root;

    function ConsumerA() {
      consumers.a = useSettings();
      return null;
    }
    function ConsumerB() {
      consumers.b = useSettings();
      return null;
    }

    act(() => {
      root = createRoot(container);
      root.render(
        React.createElement(
          SettingsProvider,
          null,
          React.createElement(ConsumerA),
          React.createElement(ConsumerB)
        )
      );
    });
    // Flush the async Store.load() effect so both consumers share the loaded store.
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    // Both consumers read the same context value — exactly one store + one save().
    expect(consumers.a).toBe(consumers.b);

    // Dashboard-style reorder through consumer A…
    await act(async () => {
      await consumers.a.save({ cardOrder: ['cpu', 'memory'] });
    });
    // …is visible to consumer B without a remount (no stale independent cache).
    expect(consumers.b.settings.cardOrder).toEqual(['cpu', 'memory']);

    // Sidebar-style reorder through consumer B does not clobber A's earlier write.
    await act(async () => {
      await consumers.b.save({ sidebarCardOrder: ['sb_cpu', 'sb_memory'] });
    });
    expect(consumers.a.settings.sidebarCardOrder).toEqual(['sb_cpu', 'sb_memory']);
    expect(consumers.a.settings.cardOrder).toEqual(['cpu', 'memory']);

    act(() => root.unmount());
  });
});

describe('useSettings ?__sim_run lazy mockBackend & dismissSaveError', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    localStorage.clear();
    delete (window as unknown as { __SIM__?: unknown }).__SIM__;
    delete (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
  });

  it('initializes window.__SIM__ via getSimBackend() before getSimHandle() when ?__sim_run= is present', async () => {
    delete (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
    delete (window as unknown as { __SIM__?: unknown }).__SIM__;
    vi.stubGlobal('location', { ...window.location, search: '?__sim_run=settings-only' });
    localStorage.setItem('sysmon_sim_settings_settings-only', JSON.stringify({ minimizeToTray: false, windowSecs: 300 }));

    const hook = renderUseSettings();
    await vi.waitFor(() => {
      expect(hook.result().loaded).toBe(true);
    });

    expect(window.__SIM__?.runId).toBe('settings-only');
    expect(hook.result().loaded).toBe(true);
    expect(hook.result().settings.minimizeToTray).toBe(false);
    expect(hook.result().settings.windowSecs).toBe(300);

    await act(async () => {
      await hook.result().save({ minimizeToTray: true });
    });
    expect(window.__SIM__?.backend.isMinimizeToTray).toBe(true);
    hook.unmount();
  });

  it('clears saveError when dismissSaveError is called', async () => {
    const failingStore = {
      get: vi.fn(async () => undefined),
      set: vi.fn(async () => { throw new Error('disk full'); }),
      save: vi.fn(async () => undefined),
    };
    const loadSpy = vi.spyOn(Store, 'load').mockResolvedValueOnce(failingStore as unknown as Store);
    (window as unknown as { __TAURI_INTERNALS__?: { invoke: () => Promise<null> } }).__TAURI_INTERNALS__ = {
      invoke: async () => null,
    };

    const hook = renderUseSettings();
    await act(async () => {
      for (let i = 0; i < 6; i += 1) await Promise.resolve();
    });
    await act(async () => {
      await hook.result().save({ windowSecs: 300 });
    });
    expect(hook.result().saveError).toBe('disk full');

    act(() => {
      hook.result().dismissSaveError();
    });
    expect(hook.result().saveError).toBeNull();
    loadSpy.mockRestore();
    hook.unmount();
  });
});
