import { test, expect } from '@playwright/test';
import { waitForFirstMetrics } from './helpers';

const ALIGNMENT_TOLERANCE_PX = 1;

interface CardGeometry {
  id: string;
  cardTop: number;
  cardHeight: number;
  primaryOffsetY: number;
  badgesOffsetY: number;
  chartOffsetY: number;
  chartHeight: number;
  rangeOffsetY: number;
}

test.describe('tile alignment and layout stability', () => {
  test('aligns headers, numbers, charts, and footers identically across every tile', async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 1600, height: 900 });
    await page.goto('/');
    await waitForFirstMetrics(page);
    await page.getByRole('button', { name: 'Tile', exact: true }).click();
    await expect(page.getByRole('button', { name: 'Tile', exact: true })).toHaveAttribute('aria-pressed', 'true');
    await expect(page.locator('svg.recharts-surface').first()).toBeVisible();

    const geometry = await page.evaluate((): CardGeometry[] => {
      const cards = Array.from(document.querySelectorAll<HTMLElement>('[data-testid^="metric-card-"]'));
      return cards.map((card) => {
        const id = (card.getAttribute('data-testid') ?? '').replace(/^metric-card-/, '');
        const cardRect = card.getBoundingClientRect();
        const primaryRect = card.querySelector(`[data-testid="metric-primary-${id}"]`)!.getBoundingClientRect();
        const badgesRect = card.querySelector(`[data-testid="metric-badges-${id}"]`)!.getBoundingClientRect();
        const chartRect = card.querySelector(`[data-testid="metric-chart-${id}"]`)!.getBoundingClientRect();
        const rangeRect = card.querySelector(`[data-testid="metric-range-${id}"]`)!.getBoundingClientRect();
        return {
          id,
          cardTop: cardRect.top,
          cardHeight: cardRect.height,
          primaryOffsetY: primaryRect.top - cardRect.top,
          badgesOffsetY: badgesRect.top - cardRect.top,
          chartOffsetY: chartRect.top - cardRect.top,
          chartHeight: chartRect.height,
          rangeOffsetY: rangeRect.top - cardRect.top,
        };
      });
    });

    expect(geometry.length).toBeGreaterThanOrEqual(4);
    const baseline = geometry[0];
    for (const card of geometry) {
      expect(Math.abs(card.cardHeight - baseline.cardHeight), `${card.id} card height matches ${baseline.id}`).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
      expect(Math.abs(card.primaryOffsetY - baseline.primaryOffsetY), `${card.id} primary number Y matches ${baseline.id}`).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
      expect(Math.abs(card.badgesOffsetY - baseline.badgesOffsetY), `${card.id} badge strip Y matches ${baseline.id}`).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
      expect(Math.abs(card.chartOffsetY - baseline.chartOffsetY), `${card.id} chart Y matches ${baseline.id}`).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
      expect(Math.abs(card.chartHeight - baseline.chartHeight), `${card.id} chart height matches ${baseline.id}`).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
      expect(Math.abs(card.rangeOffsetY - baseline.rangeOffsetY), `${card.id} range footer Y matches ${baseline.id}`).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
    }

    await page.screenshot({ path: testInfo.outputPath('tile-aligned-1600x900.png') });
  });

  for (const tileWidth of [300, 360, 440]) {
    test(`live value digit/unit changes never shift charts vertically at ${tileWidth}px tile width`, async ({ page }) => {
      await page.setViewportSize({ width: 1200, height: 900 });
      await page.goto('/');

      const deltas = await page.evaluate(async (width) => {
        const reactPath = '/node_modules/.vite/deps/react.js';
        const domPath = '/node_modules/.vite/deps/react-dom_client.js';
        const cardsPath = '/src/cards/renderCardContent.tsx';
        const { default: React } = await import(/* @vite-ignore */ reactPath);
        const { default: ReactDOM } = await import(/* @vite-ignore */ domPath);
        const { renderCardContent } = await import(/* @vite-ignore */ cardsPath);

        const fixture = document.createElement('div');
        fixture.id = 'stability-fixture';
        Object.assign(fixture.style, {
          position: 'absolute',
          top: '0',
          left: '0',
          zIndex: '1000',
          display: 'grid',
          gridTemplateColumns: `repeat(3, ${width}px)`,
          gap: '14px',
          background: '#08090C',
          padding: '16px',
        });
        document.body.appendChild(fixture);
        const root = ReactDOM.createRoot(fixture);

        const scenarios = [
          // Single-digit KiB/s, low disk throughput, low GPU telemetry
          {
            netRecv: 4,
            netSent: 2,
            diskActive: 0.5,
            diskRead: 0.1,
            diskWrite: 0.1,
            diskAvg: 0.2,
            gpuUtil: 5.0,
            gpuTemp: 42.0,
            gpuPower: 5.7,
            gpuMemUsed: 512,
            gpuFan: null as number | null,
            gpuClock: 240,
          },
          // Double-digit KiB/s (the exact transition that previously wrapped badges)
          {
            netRecv: 38,
            netSent: 64,
            diskActive: 2.9,
            diskRead: 13.6,
            diskWrite: 1.4,
            diskAvg: 0.2,
            gpuUtil: 49.8,
            gpuTemp: 59.0,
            gpuPower: 5.7,
            gpuMemUsed: 1107,
            gpuFan: null as number | null,
            gpuClock: 240,
          },
          // High MiB/s + triple-digit disk + full NVIDIA load
          {
            netRecv: 131_481,
            netSent: 42_598,
            diskActive: 100.0,
            diskRead: 450.2,
            diskWrite: 215.8,
            diskAvg: 120,
            gpuUtil: 100.0,
            gpuTemp: 88.5,
            gpuPower: 140.2,
            gpuMemUsed: 5980,
            gpuFan: 85,
            gpuClock: 2550,
          },
          // Back down to single-digit KiB/s
          {
            netRecv: 7,
            netSent: 3,
            diskActive: 1.2,
            diskRead: 0.4,
            diskWrite: 0.0,
            diskAvg: 0.1,
            gpuUtil: 12.4,
            gpuTemp: 47.0,
            gpuPower: 8.1,
            gpuMemUsed: 980,
            gpuFan: 0,
            gpuClock: 300,
          },
        ];

        const measure = () => {
          const ids = ['network', 'disk_C:', 'gpu_nv0'];
          return Object.fromEntries(
            ids.map((id) => {
              const card = fixture.querySelector<HTMLElement>(`[data-testid="metric-card-${id}"]`)!;
              const primary = card.querySelector<HTMLElement>(`[data-testid="metric-primary-${id}"]`)!;
              const chart = card.querySelector<HTMLElement>(`[data-testid="metric-chart-${id}"]`)!;
              const cardRect = card.getBoundingClientRect();
              const primaryRect = primary.getBoundingClientRect();
              const chartRect = chart.getBoundingClientRect();
              return [
                id,
                {
                  cardHeight: cardRect.height,
                  primaryTop: primaryRect.top,
                  chartTop: chartRect.top,
                  chartHeight: chartRect.height,
                },
              ];
            }),
          );
        };

        const frames: ReturnType<typeof measure>[] = [];
        for (const s of scenarios) {
          const metrics = {
            timestamps: [1000, 2000],
            cpu: [10, 20],
            latestCpu: 20,
            cpu_name: '13th Gen Intel(R) Core(TM) i5-13500HX',
            cpu_temp_c: 65,
            mem: [50, 52],
            mem_used_gb: 16.2,
            mem_total_gb: 31.7,
            net_recv: [s.netRecv, s.netRecv],
            net_sent: [s.netSent, s.netSent],
            disks: [
              {
                key: 'C:',
                values: [s.diskActive, s.diskActive],
                read_mb_s: s.diskRead,
                write_mb_s: s.diskWrite,
                avg_response_ms: s.diskAvg,
              },
            ],
            gpus: [
              {
                key: 'nv0',
                name: 'GeForce RTX 4050 Laptop GPU',
                vendor: 'nvidia',
                values: [s.gpuUtil, s.gpuUtil],
                latest: s.gpuUtil,
                temp_c: s.gpuTemp,
                nvidia: {
                  power_w: s.gpuPower,
                  mem_used_mb: s.gpuMemUsed,
                  mem_total_mb: 6141,
                  fan_speed_pct: s.gpuFan,
                  clock_mhz: s.gpuClock,
                },
              },
            ],
            degradedSensors: [],
            unavailableSensors: [],
            selfCpuPct: null,
            selfRamMb: null,
            selfWebviewCpuPct: null,
            selfWebviewRamMb: null,
            collectorError: null,
            collectorState: null,
          };

          root.render(
            React.createElement(
              React.Fragment,
              null,
              ...['network', 'disk_C:', 'gpu_nv0'].map((id) =>
                renderCardContent({
                  id,
                  metrics,
                  viewMode: 'tile',
                  hasNvidiaData: true,
                  diskNames: new Map([['C:', 'NVMe WD_BLACK SN850X 1000GB']]),
                }),
              ),
            ),
          );
          await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
          frames.push(measure());
        }

        const first = frames[0];
        const maxDrift: Record<string, number> = {};
        for (const id of Object.keys(first)) {
          let drift = 0;
          for (const frame of frames) {
            drift = Math.max(
              drift,
              Math.abs(frame[id].cardHeight - first[id].cardHeight),
              Math.abs(frame[id].primaryTop - first[id].primaryTop),
              Math.abs(frame[id].chartTop - first[id].chartTop),
              Math.abs(frame[id].chartHeight - first[id].chartHeight),
            );
          }
          maxDrift[id] = drift;
        }
        // Also verify all 3 cards in the same row share identical chartTop and primaryTop.
        const rowSpread = Math.max(
          Math.abs(first.network.chartTop - first['disk_C:'].chartTop),
          Math.abs(first.network.chartTop - first.gpu_nv0.chartTop),
          Math.abs(first.network.primaryTop - first['disk_C:'].primaryTop),
          Math.abs(first.network.primaryTop - first.gpu_nv0.primaryTop),
        );
        return { maxDrift, rowSpread };
      }, tileWidth);

      expect(deltas.rowSpread).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
      expect(deltas.maxDrift.network).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
      expect(deltas.maxDrift['disk_C:']).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
      expect(deltas.maxDrift.gpu_nv0).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
    });
  }

  test('list view aligns primary numbers, badges, and sparklines into crisp columns', async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 1600, height: 900 });
    await page.goto('/');
    await waitForFirstMetrics(page);
    await page.getByRole('button', { name: 'List', exact: true }).click();
    await expect(page.getByRole('button', { name: 'List', exact: true })).toHaveAttribute('aria-pressed', 'true');
    await expect(page.locator('svg.recharts-surface').first()).toBeVisible();

    const rows = await page.evaluate(() =>
      Array.from(document.querySelectorAll<HTMLElement>('[data-testid^="metric-card-"]')).map((card) => {
        const id = (card.getAttribute('data-testid') ?? '').replace(/^metric-card-/, '');
        const cardRect = card.getBoundingClientRect();
        const primaryRect = card.querySelector(`[data-testid="metric-primary-${id}"]`)!.getBoundingClientRect();
        const badgesRect = card.querySelector(`[data-testid="metric-badges-${id}"]`)!.getBoundingClientRect();
        const chartRect = card.querySelector(`[data-testid="metric-chart-${id}"]`)!.getBoundingClientRect();
        return {
          id,
          height: cardRect.height,
          primaryLeft: primaryRect.left,
          badgesLeft: badgesRect.left,
          chartLeft: chartRect.left,
          chartWidth: chartRect.width,
        };
      }),
    );

    expect(rows.length).toBeGreaterThanOrEqual(4);
    const baseline = rows[0];
    for (const row of rows) {
      expect(Math.abs(row.height - baseline.height), `${row.id} row height matches ${baseline.id}`).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
      expect(Math.abs(row.primaryLeft - baseline.primaryLeft), `${row.id} primary column X matches ${baseline.id}`).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
      expect(Math.abs(row.badgesLeft - baseline.badgesLeft), `${row.id} badges column X matches ${baseline.id}`).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
      expect(Math.abs(row.chartLeft - baseline.chartLeft), `${row.id} chart column X matches ${baseline.id}`).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
      expect(Math.abs(row.chartWidth - baseline.chartWidth), `${row.id} chart width matches ${baseline.id}`).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
    }

    await page.screenshot({ path: testInfo.outputPath('list-aligned-1600x900.png') });
  });

  test('default view renders compact uniform cards with aligned readout and badge columns', async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 1600, height: 900 });
    await page.goto('/');
    await waitForFirstMetrics(page);
    await expect(page.getByRole('button', { name: 'Default', exact: true })).toHaveAttribute('aria-pressed', 'true');
    await expect(page.locator('svg.recharts-surface').first()).toBeVisible();

    const cards = await page.evaluate(() =>
      Array.from(document.querySelectorAll<HTMLElement>('[data-testid^="metric-card-"]')).map((card) => {
        const id = (card.getAttribute('data-testid') ?? '').replace(/^metric-card-/, '');
        const cardRect = card.getBoundingClientRect();
        const metricRect = card.querySelector(`[data-testid="metric-value-${id}"]`)!.getBoundingClientRect();
        const badgesRect = card.querySelector(`[data-testid="metric-badges-${id}"]`)!.getBoundingClientRect();
        const chartRect = card.querySelector(`[data-testid="metric-chart-${id}"]`)!.getBoundingClientRect();
        return {
          id,
          height: cardRect.height,
          metricLeft: metricRect.left,
          badgesLeft: badgesRect.left,
          chartOffsetY: chartRect.top - cardRect.top,
          chartHeight: chartRect.height,
        };
      }),
    );

    expect(cards.length).toBeGreaterThanOrEqual(4);
    const baseline = cards[0];
    // Compact footprint: at least 3.5+ cards fit vertically on a 900px screen.
    expect(baseline.height).toBeLessThanOrEqual(215);
    for (const card of cards) {
      expect(Math.abs(card.height - baseline.height), `${card.id} height matches ${baseline.id}`).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
      expect(Math.abs(card.metricLeft - baseline.metricLeft), `${card.id} metric column X matches ${baseline.id}`).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
      expect(Math.abs(card.badgesLeft - baseline.badgesLeft), `${card.id} badges column X matches ${baseline.id}`).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
      expect(Math.abs(card.chartOffsetY - baseline.chartOffsetY), `${card.id} chart Y matches ${baseline.id}`).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
      expect(Math.abs(card.chartHeight - baseline.chartHeight), `${card.id} chart height matches ${baseline.id}`).toBeLessThanOrEqual(ALIGNMENT_TOLERANCE_PX);
    }

    await page.screenshot({ path: testInfo.outputPath('default-compact-1600x900.png') });
  });
});
