import { act } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { createRoot, type Root } from 'react-dom/client';
import { MotionConfig } from 'motion/react';
import type { CollectorStatus } from './types/metrics';
import type { Settings, SettingsContextValue } from './hooks/useSettings';
import type { SlicedHistory, UseMetricsResult } from './hooks/useMetrics';

const mockSave = vi.fn(async (_patch: Partial<Settings>) => undefined);
const mockDismissSaveError = vi.fn();
const mockTogglePaused = vi.fn(async () => true);
const mockSetPaused = vi.fn(async (next: boolean) => next);
const mockRetryMetrics = vi.fn(async () => null);
const mockReloadConnection = vi.fn();
const mockUseMetricsCalls: Array<{ windowSecs: number; enabled: boolean }> = [];

let settingsState: SettingsContextValue;
let metricsState: UseMetricsResult;

vi.mock('./hooks/useSettings', () => ({
  WINDOW_SECS_OPTIONS: [30, 60, 300, 600, 900, 1800, 3600] as const,
  LIVE_CADENCE_OPTIONS: [250, 1000, 2000, 5000] as const,
  useSettings: () => settingsState,
}));

vi.mock('./hooks/useMetrics', () => ({
  useMetrics: (windowSecs: number, enabled = true) => {
    mockUseMetricsCalls.push({ windowSecs, enabled });
    return metricsState;
  },
}));

vi.mock('./hooks/useHardwareProfile', () => ({
  useHardwareProfile: () => ({
    profile: null,
    loading: false,
    error: null,
    retry: () => undefined,
  }),
}));

vi.mock('./components/MetricChart', () => ({
  MetricChart: ({ label }: { label: string }) => <div data-testid="chart-stub" aria-label={label} />,
}));

import App from './App';

function baseSettings(overrides: Partial<Settings> = {}): Settings {
  return {
    cardOrder: ['cpu', 'memory', 'network'],
    hiddenCardIds: [],
    sidebarCardOrder: null,
    viewMode: 'default',
    windowSecs: 60,
    liveCadenceMs: 250,
    minimizeToTray: true,
    ...overrides,
  };
}

function baseMetrics(overrides: Partial<SlicedHistory> = {}): SlicedHistory {
  return {
    timestamps: [1_000, 2_000],
    cpu: [15, 25],
    latestCpu: 25,
    cpu_name: 'CPU',
    cpu_temp_c: 50,
    mem: [40, 42],
    mem_used_gb: 8,
    mem_total_gb: 16,
    disks: [],
    net_recv: [100, 200],
    net_sent: [50, 75],
    gpus: [],
    degradedSensors: [],
    unavailableSensors: [],
    selfCpuPct: 0.4,
    selfRamMb: 48,
    selfWebviewCpuPct: null,
    selfWebviewRamMb: null,
    collectorError: null,
    collectorState: 'healthy',
    ...overrides,
  };
}

function baseStatus(state: CollectorStatus['state'], overrides: Partial<CollectorStatus> = {}): CollectorStatus {
  return {
    schema_version: 1,
    state,
    generation: 1,
    attempt: 0,
    max_attempts: 3,
    reason: null,
    timestamp_ms: 2_000,
    ...overrides,
  };
}

describe('App daily-driver UX & render gating', () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    mockSave.mockClear();
    mockDismissSaveError.mockClear();
    mockTogglePaused.mockClear();
    mockSetPaused.mockClear();
    mockUseMetricsCalls.length = 0;

    (globalThis as { ResizeObserver?: unknown }).ResizeObserver = class {
      observe(): void {}
      unobserve(): void {}
      disconnect(): void {}
    };

    settingsState = {
      settings: baseSettings(),
      loaded: true,
      error: null,
      saveError: null,
      dismissSaveError: mockDismissSaveError,
      save: mockSave,
    };

    metricsState = {
      metrics: baseMetrics(),
      historyLoadError: null,
      lifecycle: baseStatus('healthy'),
      retryMetrics: mockRetryMetrics,
      reloadConnection: mockReloadConnection,
      connectionPending: false,
      paused: false,
      setPaused: mockSetPaused,
      togglePaused: mockTogglePaused,
    };

    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
    (globalThis as { ResizeObserver?: unknown }).ResizeObserver = undefined;
  });

  async function renderApp(): Promise<void> {
    await act(async () => {
      root.render(
        <MotionConfig reducedMotion="user">
          <App />
        </MotionConfig>,
      );
      await Promise.resolve();
    });
  }

  it('passes loaded as enabled to useMetrics to skip redundant get_history(60) before settings load', async () => {
    settingsState = { ...settingsState, loaded: false, settings: baseSettings({ windowSecs: 300 }) };
    await renderApp();
    expect(mockUseMetricsCalls.at(-1)).toEqual({ windowSecs: 300, enabled: false });

    settingsState = { ...settingsState, loaded: true };
    await renderApp();
    expect(mockUseMetricsCalls.at(-1)).toEqual({ windowSecs: 300, enabled: true });
  });

  it('renders Pause/Resume button and guards the Space shortcut inside interactive/dialog/editable targets', async () => {
    await renderApp();

    const pauseBtn = container.querySelector('[data-testid="pause-stream-button"]') as HTMLButtonElement;
    expect(pauseBtn).not.toBeNull();
    expect(pauseBtn.getAttribute('aria-pressed')).toBe('false');
    expect(pauseBtn.textContent).toContain('Pause');

    act(() => {
      pauseBtn.click();
    });
    expect(mockTogglePaused).toHaveBeenCalledTimes(1);

    // Space on document body toggles pause.
    act(() => {
      document.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', code: 'Space', bubbles: true }));
    });
    expect(mockTogglePaused).toHaveBeenCalledTimes(2);

    // Modifiers must be ignored.
    for (const mod of [{ ctrlKey: true }, { metaKey: true }, { altKey: true }, { shiftKey: true }]) {
      act(() => {
        document.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', code: 'Space', bubbles: true, ...mod }));
      });
    }
    expect(mockTogglePaused).toHaveBeenCalledTimes(2);

    // Interactive elements, dialogs, and contenteditable must ignore Space.
    const select = container.querySelector('select') as HTMLSelectElement;
    const input = document.createElement('input');
    const textarea = document.createElement('textarea');
    const roleBtn = document.createElement('div');
    roleBtn.setAttribute('role', 'button');
    roleBtn.tabIndex = 0;
    const dialog = document.createElement('div');
    dialog.setAttribute('role', 'dialog');
    const insideDialog = document.createElement('span');
    insideDialog.tabIndex = 0;
    dialog.appendChild(insideDialog);
    const editable = document.createElement('div');
    editable.setAttribute('contenteditable', 'true');
    editable.tabIndex = 0;
    const roleCombo = document.createElement('div');
    roleCombo.setAttribute('role', 'combobox');
    roleCombo.tabIndex = 0;
    const roleMenu = document.createElement('div');
    roleMenu.setAttribute('role', 'menu');
    const roleMenuItem = document.createElement('div');
    roleMenuItem.setAttribute('role', 'menuitem');
    roleMenuItem.tabIndex = 0;
    roleMenu.appendChild(roleMenuItem);
    const anchor = document.createElement('a');
    anchor.href = '#top';
    anchor.textContent = 'link';
    container.append(input, textarea, roleBtn, dialog, editable, roleCombo, roleMenu, anchor);

    for (const el of [pauseBtn, select, input, textarea, roleBtn, insideDialog, editable, roleCombo, roleMenuItem, anchor]) {
      act(() => {
        el.focus();
        el.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', code: 'Space', bubbles: true }));
      });
    }
    expect(mockTogglePaused).toHaveBeenCalledTimes(2);
  });

  it('displays Live, Paused, Degraded status pill with Sensor notes, WebView2 overhead, and popover details', async () => {
    await renderApp();
    const pill = container.querySelector('[data-testid="collector-status-pill"]') as HTMLButtonElement;
    expect(pill.textContent).toContain('Live');
    expect(pill.textContent).toContain('0.4% · 48 MB');

    // Expected unavailable sensors keep pill Live and show Sensor notes
    metricsState = {
      ...metricsState,
      metrics: baseMetrics({
        unavailableSensors: ['cpu_temp', 'nvidia_standby'],
        selfWebviewCpuPct: 0.2,
        selfWebviewRamMb: 34,
      }),
    };
    await renderApp();
    expect(pill.textContent).toContain('Live');
    expect(pill.textContent).not.toContain('Degraded');

    await act(async () => {
      pill.click();
    });
    let popover = document.body.querySelector('#collector-status-popover');
    expect(popover).not.toBeNull();
    expect(popover!.textContent).toContain('Sensor notes');
    expect(popover!.textContent).toContain('CPU temp: unavailable in standard user mode');
    expect(popover!.textContent).toContain('NVIDIA dGPU: idle / low-power standby');
    expect(popover!.textContent).toContain('WebView2');
    expect(popover!.textContent).toContain('0.2% · 34 MB');

    // Close popover before testing Paused & Degraded
    await act(async () => {
      pill.click();
    });

    // Paused state
    metricsState = { ...metricsState, paused: true };
    await renderApp();
    expect(pill.textContent).toContain('Paused');

    // Degraded state + popover listing operational degraded sensors
    metricsState = {
      ...metricsState,
      paused: false,
      metrics: baseMetrics({ degradedSensors: ['gpu_pdh', 'nvml'] }),
    };
    await renderApp();
    expect(pill.textContent).toContain('Degraded');

    await act(async () => {
      pill.click();
    });
    popover = document.body.querySelector('#collector-status-popover');
    expect(popover).not.toBeNull();
    expect(popover!.textContent).toContain('GPU PDH counter unavailable');
    expect(popover!.textContent).toContain('NVIDIA NVML telemetry unavailable');
  });

  it('changes live cadence via CadenceSelector and disambiguates duplicate GPU names in MetricCardSelector', async () => {
    settingsState = {
      ...settingsState,
      settings: baseSettings({
        cardOrder: ['cpu', 'memory', 'network', 'gpu_luid_1', 'gpu_luid_2'],
      }),
    };
    metricsState = {
      ...metricsState,
      metrics: baseMetrics({
        gpus: [
          { key: 'luid_1', name: 'GeForce RTX 3060', vendor: 'nvidia', values: [20], latest: 20 },
          { key: 'luid_2', name: 'GeForce RTX 3060', vendor: 'nvidia', values: [30], latest: 30 },
        ],
      }),
    };
    await renderApp();

    const cadenceSelect = container.querySelector('[data-testid="cadence-selector"]') as HTMLSelectElement;
    expect(cadenceSelect).not.toBeNull();
    expect(cadenceSelect.value).toBe('250');
    act(() => {
      cadenceSelect.value = '2000';
      cadenceSelect.dispatchEvent(new Event('change', { bubbles: true }));
    });
    expect(mockSave).toHaveBeenCalledWith({ liveCadenceMs: 2000 });

    const metricsTrigger = Array.from(container.querySelectorAll('button')).find((b) =>
      b.textContent?.includes('Metrics (')
    ) as HTMLButtonElement;
    await act(async () => {
      metricsTrigger.click();
    });
    const selectorPanel = document.body.querySelector('#metric-card-selector-panel');
    expect(selectorPanel).not.toBeNull();
    expect(selectorPanel!.textContent).toContain('GeForce RTX 3060 (1)');
    expect(selectorPanel!.textContent).toContain('GeForce RTX 3060 (2)');
  });

  it('resets layout while preserving minimizeToTray, toggles minimizeToTray, and dismisses saveError', async () => {
    settingsState = {
      ...settingsState,
      settings: baseSettings({
        cardOrder: ['network', 'cpu'],
        hiddenCardIds: ['memory'],
        sidebarCardOrder: ['sb_network'],
        viewMode: 'tile',
        windowSecs: 300,
        liveCadenceMs: 2000,
        minimizeToTray: false,
      }),
      saveError: 'disk full',
    };
    await renderApp();

    // Reset Layout preserves minimizeToTray (not included in patch).
    const resetBtn = container.querySelector('[data-testid="reset-layout-button"]') as HTMLButtonElement;
    act(() => {
      resetBtn.click();
    });
    expect(mockSave).toHaveBeenCalledWith({
      cardOrder: null,
      hiddenCardIds: [],
      sidebarCardOrder: null,
      viewMode: 'default',
      windowSecs: 60,
      liveCadenceMs: 250,
    });

    // Minimize to tray toggle
    const trayToggle = container.querySelector('[data-testid="minimize-to-tray-toggle"]') as HTMLButtonElement;
    expect(trayToggle.getAttribute('aria-checked')).toBe('false');
    act(() => {
      trayToggle.click();
    });
    expect(mockSave).toHaveBeenCalledWith({ minimizeToTray: true });

    // Dismissable save-error-banner
    expect(container.querySelector('[data-testid="save-error-banner"]')).not.toBeNull();
    const dismissBtn = container.querySelector('[data-testid="dismiss-save-error"]') as HTMLButtonElement;
    act(() => {
      dismissBtn.click();
    });
    expect(mockDismissSaveError).toHaveBeenCalledTimes(1);
  });

  it('suppresses collector-error-banner during starting state', async () => {
    metricsState = {
      ...metricsState,
      lifecycle: baseStatus('starting'),
      metrics: baseMetrics({ collectorState: 'starting', collectorError: 'previous session died' }),
    };
    await renderApp();
    expect(container.querySelector('[data-testid="collector-error-banner"]')).toBeNull();

    metricsState = {
      ...metricsState,
      lifecycle: baseStatus('failed', { reason: 'budget exhausted' }),
      metrics: baseMetrics({ collectorState: 'failed', collectorError: 'budget exhausted' }),
    };
    await renderApp();
    expect(container.querySelector('[data-testid="collector-error-banner"]')).not.toBeNull();
  });
});
