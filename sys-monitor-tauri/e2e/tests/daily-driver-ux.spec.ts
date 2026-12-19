import { test, expect } from '@playwright/test';
import { readCardIds, waitForFirstMetrics } from './helpers';

test.describe('daily-driver UX polish', () => {
  test('status pill shows Live, self-overhead, and Degraded popover details', async ({ page }) => {
    await page.goto('/');
    await waitForFirstMetrics(page);
    await expect(page.getByTestId('metric-card-cpu')).not.toContainText('Rendering chart…');
    await expect(page.getByTestId('metric-card-cpu').locator('.recharts-cartesian-axis-tick-value').first()).toBeVisible();

    const pill = page.getByTestId('collector-status-pill');
    await expect(pill).toBeVisible();
    await expect(pill).toContainText('Live');
    await expect(page.getByTestId('collector-self-overhead')).toContainText('0.4% · 48 MB');

    await page.evaluate(() => {
      window.__SIM__?.backend.injectFault({ kind: 'unavailable-sensors', sensors: ['cpu_temp', 'nvidia_standby'] });
    });
    await page.waitForTimeout(350);
    await expect(pill).toContainText('Live');
    await pill.click();
    let popover = page.getByRole('dialog', { name: 'Collector health details' });
    await expect(popover).toBeVisible();
    await expect(popover).toContainText('Sensor notes');
    await expect(popover).toContainText('CPU temp: unavailable in standard user mode');
    await expect(popover).toContainText('NVIDIA dGPU: idle / low-power standby');
    await page.keyboard.press('Escape');
    await expect(popover).toHaveCount(0);

    await page.evaluate(() => {
      window.__SIM__?.backend.injectFault({ kind: 'degraded-sensors', sensors: ['gpu_pdh', 'nvml'] });
    });

    await expect(pill).toContainText('Degraded', { timeout: 5_000 });
    await pill.click();
    popover = page.getByRole('dialog', { name: 'Collector health details' });
    await expect(popover).toBeVisible();
    await expect(popover).toContainText('GPU PDH counter unavailable');
    await expect(popover).toContainText('NVIDIA NVML telemetry unavailable');

    await page.keyboard.press('Escape');
    await expect(popover).toHaveCount(0);
    await expect(pill).toBeFocused();
  });

  test('Pause/Resume button and Space shortcut freeze and resume live telemetry', async ({ page }) => {
    await page.goto('/');
    await waitForFirstMetrics(page);
    await expect(page.getByTestId('metric-card-cpu')).not.toContainText('Rendering chart…');
    await expect(page.getByTestId('metric-card-cpu').locator('.recharts-cartesian-axis-tick-value').first()).toBeVisible();

    const pauseBtn = page.getByTestId('pause-stream-button');
    const pill = page.getByTestId('collector-status-pill');

    await expect(pauseBtn).toHaveAttribute('aria-pressed', 'false');
    await pauseBtn.click();
    await expect(pauseBtn).toHaveAttribute('aria-pressed', 'true');
    await expect(pill).toContainText('Paused');

    // Values remain frozen while paused.
    const cpuText = await page.getByTestId('metric-card-cpu').innerText();
    await page.waitForTimeout(800);
    expect(await page.getByTestId('metric-card-cpu').innerText()).toBe(cpuText);

    // Space inside select must NOT toggle pause.
    const select = page.getByRole('combobox', { name: 'History time range' });
    await select.focus();
    await page.keyboard.press('Space');
    await expect(pauseBtn).toHaveAttribute('aria-pressed', 'true');

    // Blur to body and press Space to resume.
    await select.evaluate((el) => el.blur());
    await page.keyboard.press('Space');
    await expect(pauseBtn).toHaveAttribute('aria-pressed', 'false');
    await expect(pill).toContainText('Live');
  });

  test('Reset Layout restores defaults and minimize-to-tray persists in sim run', async ({ page }) => {
    await page.goto('/?__sim_run=ux-reset-tray');
    await waitForFirstMetrics(page);

    const trayToggle = page.getByTestId('minimize-to-tray-toggle');
    await expect(trayToggle).toHaveAttribute('aria-checked', 'true');
    await trayToggle.click();
    await expect(trayToggle).toHaveAttribute('aria-checked', 'false');

    await page.getByRole('button', { name: 'Tile', exact: true }).click();
    await page.getByRole('combobox', { name: 'History time range' }).selectOption('300');
    await page.getByTestId('cadence-selector').selectOption('2000');
    await expect(page.getByTestId('cadence-selector')).toHaveValue('2000');
    await page.getByRole('button', { name: /Metrics/ }).click();
    await page.getByRole('dialog', { name: 'Metric card visibility' }).getByRole('checkbox', { name: 'Memory', exact: true }).uncheck();
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('metric-card-memory')).toHaveCount(0);

    await page.getByTestId('reset-layout-button').click();

    await expect(page.getByRole('button', { name: 'Default', exact: true })).toHaveAttribute('aria-pressed', 'true');
    await expect(page.getByRole('combobox', { name: 'History time range' })).toHaveValue('60');
    await expect(page.getByTestId('cadence-selector')).toHaveValue('250');
    await expect(page.getByTestId('metric-card-memory')).toBeVisible();
    expect(await readCardIds(page)).toContain('cpu');
    // Reset Layout preserves minimizeToTray.
    await expect(trayToggle).toHaveAttribute('aria-checked', 'false');

    // Persists across reload in __sim_run mode.
    await page.reload();
    await waitForFirstMetrics(page);
    await expect(page.getByTestId('minimize-to-tray-toggle')).toHaveAttribute('aria-checked', 'false');
  });

  for (const viewport of [
    { width: 400, height: 300 },
    { width: 1440, height: 900 },
  ]) {
    test(`toolbar and new controls fit cleanly without overflow at ${viewport.width}x${viewport.height}`, async ({ page }, testInfo) => {
      await page.setViewportSize(viewport);
      await page.goto('/');
      await waitForFirstMetrics(page);
      await expect(page.getByTestId('collector-status-pill')).toContainText('Live');
      await expect(page.locator('svg.recharts-surface').first()).toBeVisible();

      const overflow = await page.evaluate(
        () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
      );
      expect(overflow).toBeLessThanOrEqual(1);

      const scrollerOverflow = await page
        .getByTestId('dashboard-scroll-area')
        .evaluate((el) => el.scrollWidth - el.clientWidth);
      expect(scrollerOverflow).toBeLessThanOrEqual(1);

      await expect(page.getByTestId('collector-status-pill')).toBeInViewport();
      await expect(page.getByTestId('pause-stream-button')).toBeInViewport();
      await expect(page.getByTestId('reset-layout-button')).toBeInViewport();
      await expect(page.getByTestId('minimize-to-tray-toggle')).toBeInViewport();

      await page.screenshot({ path: testInfo.outputPath(`daily-driver-${viewport.width}x${viewport.height}.png`) });
    });
  }
});
