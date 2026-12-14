import React, { useEffect, useState } from 'react';
import { motion, AnimatePresence } from 'motion/react';
import {
  Activity,
  Cpu,
  Flame,
  Gauge,
  HardDrive,
  MemoryStick,
  Network,
  Palette,
  Radio,
  Sliders,
  Sparkles,
  Volume2,
  VolumeX,
  Zap,
} from 'lucide-react';
import { STUDIO_THEMES, getStudioTheme, type StudioThemeId } from './reboot/themes';
import { synthAudio } from './reboot/synthAudio';
import { usePulseTelemetry } from './reboot/usePulseTelemetry';
import { EngineRoomStage } from './reboot/components/EngineRoomStage';
import { ReactorDial } from './reboot/components/ReactorDial';
import { CoreEqualizer } from './reboot/components/CoreEqualizer';
import { OscilloscopeRibbon } from './reboot/components/OscilloscopeRibbon';

type StudioTab = 'engine' | 'oscilloscope' | 'hardware' | 'themes';

const NAV_TABS: { id: StudioTab; label: string; icon: React.ReactNode }[] = [
  { id: 'engine', label: 'Engine Room', icon: <Gauge size={16} /> },
  { id: 'oscilloscope', label: 'Oscilloscope Lab', icon: <Activity size={16} /> },
  { id: 'hardware', label: 'Hardware Specs', icon: <Cpu size={16} /> },
  { id: 'themes', label: 'Studio Themes', icon: <Palette size={16} /> },
];

function formatUptime(totalSec: number): string {
  const h = Math.floor(totalSec / 3600);
  const m = Math.floor((totalSec % 3600) / 60);
  const s = totalSec % 60;
  return `${String(h).padStart(2, '0')}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

export default function App() {
  const telemetry = usePulseTelemetry();
  const [activeTab, setActiveTab] = useState<StudioTab>('engine');
  const [soundEnabled, setSoundEnabled] = useState(true);
  const [themeId, setThemeId] = useState<StudioThemeId>(() => {
    try {
      const saved = window.localStorage.getItem('pulse-lab-theme') as StudioThemeId | null;
      if (saved && STUDIO_THEMES.some((t) => t.id === saved)) return saved;
    } catch {
      // ignore storage errors
    }
    return 'braun-cream';
  });

  const activeTheme = getStudioTheme(themeId);

  useEffect(() => {
    const root = document.documentElement;
    root.dataset.pulseTheme = activeTheme.id;
    root.dataset.pulseMode = activeTheme.mode;
    for (const [key, val] of Object.entries(activeTheme.vars)) {
      root.style.setProperty(key, val);
    }
    try {
      window.localStorage.setItem('pulse-lab-theme', activeTheme.id);
    } catch {
      // ignore storage errors
    }
  }, [activeTheme]);

  useEffect(() => {
    synthAudio.setEnabled(soundEnabled);
  }, [soundEnabled]);

  const handleSelectTab = (tab: StudioTab) => {
    synthAudio.playSwitchPop();
    setActiveTab(tab);
  };

  const handleSelectTheme = (id: StudioThemeId) => {
    setThemeId(id);
    synthAudio.playRotaryClick(1.18);
  };

  const handleToggleSound = () => {
    const next = !soundEnabled;
    setSoundEnabled(next);
    synthAudio.setEnabled(next);
    if (next) synthAudio.playThermalChime(false);
  };

  const handleToggleSourceMode = () => {
    synthAudio.playSwitchPop();
    telemetry.setSourceMode(telemetry.sourceMode === 'live' ? 'sim' : 'live');
  };

  const thermalStatus =
    telemetry.cpuTempC >= 82 ? 'HOT' : telemetry.cpuTempC >= 68 ? 'WARM' : 'COOL';
  const cpuStatus =
    telemetry.cpuPct >= 85 ? 'PEAK' : telemetry.cpuPct >= 50 ? 'BUSY' : 'IDLE';
  const gpuStatus =
    telemetry.gpuPct >= 85 ? 'FORGE' : telemetry.gpuPct >= 45 ? 'ACTIVE' : 'CALM';
  const ramStatus =
    telemetry.ramPct >= 85 ? 'TIGHT' : telemetry.ramPct >= 60 ? 'STEADY' : 'AMP';

  return (
    <div className="pl-shell">
      <div className="pl-backdrop-mesh" aria-hidden="true" />

      {/* Top Anodized Studio Bar */}
      <header className="pl-topbar">
        <div className="pl-brand">
          <div className="pl-brand-mark" aria-hidden="true">
            <Zap size={18} strokeWidth={2.6} />
          </div>
          <div>
            <div className="pl-brand-title">PULSE LAB</div>
            <div className="pl-brand-sub">LIVING MACHINE OBSERVATORY · v2.0</div>
          </div>
        </div>

        {/* Floating Tactile Pill Navigation */}
        <nav className="pl-pill-nav" aria-label="Pulse Lab Sections">
          {NAV_TABS.map((tab) => {
            const isActive = activeTab === tab.id;
            return (
              <button
                key={tab.id}
                type="button"
                className={`pl-pill-btn ${isActive ? 'is-active' : ''}`}
                onClick={() => handleSelectTab(tab.id)}
              >
                {isActive && (
                  <motion.span
                    layoutId="pl-active-pill"
                    className="pl-pill-bg"
                    transition={{ type: 'spring', stiffness: 460, damping: 32 }}
                  />
                )}
                <span className="pl-pill-inner">
                  {tab.icon}
                  <span>{tab.label}</span>
                </span>
              </button>
            );
          })}
        </nav>

        {/* Right Utility Controls */}
        <div className="pl-topbar-actions">
          <button
            type="button"
            className={`pl-mode-badge ${telemetry.sourceMode === 'live' && telemetry.isNativeTauri ? 'is-live' : 'is-sim'}`}
            onClick={handleToggleSourceMode}
            title={
              telemetry.isNativeTauri
                ? 'Switch between Live Tauri Telemetry and Interactive Lab Simulator'
                : 'Running in Interactive Lab Simulator (Tauri native telemetry auto-activates in desktop app)'
            }
          >
            <Radio size={13} />
            <span>
              {telemetry.sourceMode === 'live' && telemetry.isNativeTauri
                ? 'LIVE TAURI'
                : 'LAB SIM'}
            </span>
          </button>

          <button
            type="button"
            className={`pl-icon-key ${soundEnabled ? 'is-on' : ''}`}
            onClick={handleToggleSound}
            aria-label={soundEnabled ? 'Mute tactile synth audio' : 'Enable tactile synth audio'}
            title={soundEnabled ? 'Synth SFX: ON' : 'Synth SFX: OFF'}
          >
            {soundEnabled ? <Volume2 size={16} /> : <VolumeX size={16} />}
          </button>

          <div className="pl-swatch-strip" role="group" aria-label="Quick Studio Palette">
            {STUDIO_THEMES.map((t) => (
              <button
                key={t.id}
                type="button"
                className={`pl-swatch-dot ${t.id === themeId ? 'is-active' : ''}`}
                style={{ background: t.swatches[1] }}
                onClick={() => handleSelectTheme(t.id)}
                title={t.name}
                aria-label={`Switch theme to ${t.name}`}
              />
            ))}
          </div>
        </div>
      </header>

      {/* Main Workshop Canvas */}
      <main className="pl-main">
        <AnimatePresence mode="wait">
          {activeTab === 'engine' && (
            <motion.div
              key="engine"
              className="pl-view-stack"
              initial={{ opacity: 0, y: 12 }}
              animate={{ opacity: 1, y: 0 }}
              exit={{ opacity: 0, y: -8 }}
              transition={{ duration: 0.22 }}
            >
              <EngineRoomStage telemetry={telemetry} />

              {/* Four Tactile Analog-Meets-Clay Reactor Dials */}
              <section className="pl-dial-grid" aria-label="Primary Reactor Gauges">
                <ReactorDial
                  label="CPU Reactor"
                  sublabel="Compute Load"
                  value={telemetry.cpuPct}
                  unit="%"
                  accentColor="var(--pl-accent-cpu)"
                  statusTag={cpuStatus}
                  icon={<Cpu size={15} />}
                  onInspect={() => setActiveTab('oscilloscope')}
                />
                <ReactorDial
                  label="GPU Forge"
                  sublabel="Shader Pipeline"
                  value={telemetry.gpuPct}
                  unit="%"
                  accentColor="var(--pl-accent-gpu)"
                  statusTag={gpuStatus}
                  icon={<Sparkles size={15} />}
                  onInspect={() => setActiveTab('hardware')}
                />
                <ReactorDial
                  label="Memory Deck"
                  sublabel={`${telemetry.ramUsedGb} / ${telemetry.ramTotalGb} GB`}
                  value={telemetry.ramPct}
                  unit="%"
                  accentColor="var(--pl-accent-ram)"
                  statusTag={ramStatus}
                  icon={<MemoryStick size={15} />}
                  onInspect={() => setActiveTab('hardware')}
                />
                <ReactorDial
                  label="Thermal Core"
                  sublabel="Package Temp"
                  value={telemetry.cpuTempC}
                  max={105}
                  unit="°C"
                  accentColor="var(--pl-accent-thermal)"
                  statusTag={thermalStatus}
                  icon={<Flame size={15} />}
                  onInspect={() => setActiveTab('oscilloscope')}
                />
              </section>

              {/* 16-Core Synth Equalizer + Compact Live Oscilloscope */}
              <div className="pl-engine-lower">
                <CoreEqualizer cores={telemetry.cores} cpuName={telemetry.cpuName} />
                <OscilloscopeRibbon
                  history={telemetry.history}
                  paused={telemetry.paused}
                  onTogglePaused={() => telemetry.setPaused(!telemetry.paused)}
                  compact
                />
              </div>
            </motion.div>
          )}

          {activeTab === 'oscilloscope' && (
            <motion.div
              key="oscilloscope"
              className="pl-view-stack"
              initial={{ opacity: 0, y: 12 }}
              animate={{ opacity: 1, y: 0 }}
              exit={{ opacity: 0, y: -8 }}
              transition={{ duration: 0.22 }}
            >
              <OscilloscopeRibbon
                history={telemetry.history}
                paused={telemetry.paused}
                onTogglePaused={() => telemetry.setPaused(!telemetry.paused)}
              />

              <CoreEqualizer cores={telemetry.cores} cpuName={telemetry.cpuName} />

              {/* Network & Storage Telemetry Cards */}
              <div className="pl-io-grid">
                <section className="pl-panel">
                  <div className="pl-panel-head">
                    <div>
                      <div className="pl-eyebrow">UPLINK &amp; DOWNLINK</div>
                      <h3 className="pl-panel-title">Network Pulse</h3>
                    </div>
                    <Network size={18} className="pl-muted-icon" />
                  </div>
                  <div className="pl-io-metrics">
                    <div className="pl-io-box">
                      <span className="pl-io-label">DOWNLOAD</span>
                      <span className="pl-io-val" style={{ color: 'var(--pl-accent-net)' }}>
                        {telemetry.netDownMbps.toFixed(1)} <small>Mbps</small>
                      </span>
                    </div>
                    <div className="pl-io-box">
                      <span className="pl-io-label">UPLOAD</span>
                      <span className="pl-io-val" style={{ color: 'var(--pl-accent-gpu)' }}>
                        {telemetry.netUpMbps.toFixed(1)} <small>Mbps</small>
                      </span>
                    </div>
                  </div>
                </section>

                <section className="pl-panel">
                  <div className="pl-panel-head">
                    <div>
                      <div className="pl-eyebrow">STORAGE THROUGHPUT</div>
                      <h3 className="pl-panel-title">NVMe Vault Activity</h3>
                    </div>
                    <HardDrive size={18} className="pl-muted-icon" />
                  </div>
                  <div className="pl-disk-mini-list">
                    {telemetry.disks.map((disk) => (
                      <div key={disk.key} className="pl-disk-mini-row">
                        <div className="pl-disk-mini-top">
                          <strong>{disk.name}</strong>
                          <span>
                            R {disk.readMbS} · W {disk.writeMbS} MB/s
                          </span>
                        </div>
                        <div className="pl-meter-track">
                          <div
                            className="pl-meter-fill"
                            style={{
                              width: `${Math.min(100, disk.activePct)}%`,
                              background: 'var(--pl-accent-disk)',
                            }}
                          />
                        </div>
                      </div>
                    ))}
                  </div>
                </section>
              </div>
            </motion.div>
          )}

          {activeTab === 'hardware' && (
            <motion.div
              key="hardware"
              className="pl-view-stack"
              initial={{ opacity: 0, y: 12 }}
              animate={{ opacity: 1, y: 0 }}
              exit={{ opacity: 0, y: -8 }}
              transition={{ duration: 0.22 }}
            >
              <section className="pl-panel">
                <div className="pl-panel-head">
                  <div>
                    <div className="pl-eyebrow">MACHINE BLUEPRINT</div>
                    <h3 className="pl-panel-title">Hardware Observatory Specs</h3>
                  </div>
                  <div className="pl-stat-chip">
                    <span className="pl-stat-chip-k">SESSION</span>
                    <span className="pl-stat-chip-v">{formatUptime(telemetry.uptimeSeconds)}</span>
                  </div>
                </div>

                <div className="pl-spec-grid">
                  {/* CPU Card */}
                  <div className="pl-spec-card">
                    <div className="pl-spec-head">
                      <Cpu size={18} style={{ color: 'var(--pl-accent-cpu)' }} />
                      <span>Processor Architecture</span>
                    </div>
                    <div className="pl-spec-title">{telemetry.cpuName}</div>
                    <dl className="pl-spec-dl">
                      <div>
                        <dt>Vendor</dt>
                        <dd>{telemetry.cpuVendor}</dd>
                      </div>
                      <div>
                        <dt>Active Load</dt>
                        <dd>{telemetry.cpuPct.toFixed(1)}%</dd>
                      </div>
                      <div>
                        <dt>Package Temp</dt>
                        <dd>{telemetry.cpuTempC.toFixed(1)} °C</dd>
                      </div>
                      <div>
                        <dt>Equalizer Channels</dt>
                        <dd>{telemetry.cores.length} Logical</dd>
                      </div>
                    </dl>
                  </div>

                  {/* Memory Card */}
                  <div className="pl-spec-card">
                    <div className="pl-spec-head">
                      <MemoryStick size={18} style={{ color: 'var(--pl-accent-ram)' }} />
                      <span>Unified Memory Deck</span>
                    </div>
                    <div className="pl-spec-title">
                      {telemetry.ramUsedGb} GB / {telemetry.ramTotalGb} GB
                    </div>
                    <dl className="pl-spec-dl">
                      <div>
                        <dt>Utilization</dt>
                        <dd>{telemetry.ramPct.toFixed(1)}%</dd>
                      </div>
                      <div>
                        <dt>Headroom</dt>
                        <dd>{Math.max(0, telemetry.ramTotalGb - telemetry.ramUsedGb).toFixed(1)} GB</dd>
                      </div>
                      <div>
                        <dt>Collector State</dt>
                        <dd>{telemetry.collectorState.toUpperCase()}</dd>
                      </div>
                      <div>
                        <dt>Runtime Bridge</dt>
                        <dd>{telemetry.isNativeTauri ? 'Tauri IPC v7' : 'Browser Lab Sim'}</dd>
                      </div>
                    </dl>
                  </div>

                  {/* GPUs */}
                  {telemetry.gpus.map((gpu) => (
                    <div key={gpu.key} className="pl-spec-card">
                      <div className="pl-spec-head">
                        <Sparkles size={18} style={{ color: 'var(--pl-accent-gpu)' }} />
                        <span>Graphics Forge ({gpu.vendor.toUpperCase()})</span>
                      </div>
                      <div className="pl-spec-title">{gpu.name}</div>
                      <dl className="pl-spec-dl">
                        <div>
                          <dt>Core Util</dt>
                          <dd>{gpu.utilPct.toFixed(1)}%</dd>
                        </div>
                        <div>
                          <dt>Temperature</dt>
                          <dd>{gpu.tempC.toFixed(1)} °C</dd>
                        </div>
                        {gpu.powerW !== null && (
                          <div>
                            <dt>Board Power</dt>
                            <dd>{Math.round(gpu.powerW)} W</dd>
                          </div>
                        )}
                        {gpu.clockMhz !== null && (
                          <div>
                            <dt>Core Clock</dt>
                            <dd>{Math.round(gpu.clockMhz)} MHz</dd>
                          </div>
                        )}
                        {gpu.vramUsedGb !== null && gpu.vramTotalGb !== null && (
                          <div>
                            <dt>VRAM</dt>
                            <dd>
                              {gpu.vramUsedGb} / {gpu.vramTotalGb} GB
                            </dd>
                          </div>
                        )}
                        {gpu.fanPct !== null && (
                          <div>
                            <dt>Fan RPM</dt>
                            <dd>{Math.round(gpu.fanPct)}%</dd>
                          </div>
                        )}
                      </dl>
                    </div>
                  ))}

                  {/* Disks */}
                  {telemetry.disks.map((disk) => (
                    <div key={disk.key} className="pl-spec-card">
                      <div className="pl-spec-head">
                        <HardDrive size={18} style={{ color: 'var(--pl-accent-disk)' }} />
                        <span>Storage Drive · {disk.kind}</span>
                      </div>
                      <div className="pl-spec-title">{disk.name}</div>
                      <dl className="pl-spec-dl">
                        <div>
                          <dt>Active Time</dt>
                          <dd>{disk.activePct.toFixed(1)}%</dd>
                        </div>
                        <div>
                          <dt>Read Speed</dt>
                          <dd>{disk.readMbS} MB/s</dd>
                        </div>
                        <div>
                          <dt>Write Speed</dt>
                          <dd>{disk.writeMbS} MB/s</dd>
                        </div>
                        <div>
                          <dt>Avg Latency</dt>
                          <dd>{disk.latencyMs} ms</dd>
                        </div>
                      </dl>
                    </div>
                  ))}
                </div>
              </section>
            </motion.div>
          )}

          {activeTab === 'themes' && (
            <motion.div
              key="themes"
              className="pl-view-stack"
              initial={{ opacity: 0, y: 12 }}
              animate={{ opacity: 1, y: 0 }}
              exit={{ opacity: 0, y: -8 }}
              transition={{ duration: 0.22 }}
            >
              <section className="pl-panel">
                <div className="pl-panel-head">
                  <div>
                    <div className="pl-eyebrow">TACTILE CHASSIS FINISHES</div>
                    <h3 className="pl-panel-title">Studio Themes</h3>
                  </div>
                  <Palette size={18} className="pl-muted-icon" />
                </div>

                <div className="pl-theme-grid">
                  {STUDIO_THEMES.map((theme) => {
                    const isSelected = theme.id === themeId;
                    return (
                      <motion.button
                        key={theme.id}
                        type="button"
                        whileHover={{ y: -3 }}
                        whileTap={{ scale: 0.985 }}
                        className={`pl-theme-card ${isSelected ? 'is-selected' : ''}`}
                        onClick={() => handleSelectTheme(theme.id)}
                      >
                        <div className="pl-theme-card-top">
                          <span className="pl-theme-badge">{theme.badge}</span>
                          {isSelected && <span className="pl-theme-active-tag">ACTIVE</span>}
                        </div>
                        <div className="pl-theme-name">{theme.name}</div>
                        <p className="pl-theme-tagline">{theme.tagline}</p>
                        <div className="pl-theme-swatches">
                          {theme.swatches.map((hex, i) => (
                            <span
                              key={i}
                              className="pl-theme-chip"
                              style={{ background: hex }}
                              title={hex}
                            />
                          ))}
                        </div>
                      </motion.button>
                    );
                  })}
                </div>
              </section>

              {/* Web Audio Tactile Synth Test Deck */}
              <section className="pl-panel">
                <div className="pl-panel-head">
                  <div>
                    <div className="pl-eyebrow">WEB AUDIO FOLEY ENGINE</div>
                    <h3 className="pl-panel-title">Tactile Soundboard</h3>
                  </div>
                  <Sliders size={18} className="pl-muted-icon" />
                </div>
                <div className="pl-synth-pad">
                  <button
                    type="button"
                    className="pl-tactile-btn"
                    onClick={() => synthAudio.playRotaryClick(1.0)}
                  >
                    Rotary Detent Click
                  </button>
                  <button
                    type="button"
                    className="pl-tactile-btn"
                    onClick={() => synthAudio.playTurboHum(0.85)}
                  >
                    Turbo Turbine Hum
                  </button>
                  <button
                    type="button"
                    className="pl-tactile-btn"
                    onClick={() => synthAudio.playThermalChime(false)}
                  >
                    Cool Marimba Chime
                  </button>
                  <button
                    type="button"
                    className="pl-tactile-btn"
                    onClick={() => synthAudio.playThermalChime(true)}
                  >
                    Hot Reactor Alert
                  </button>
                  <button
                    type="button"
                    className="pl-tactile-btn"
                    onClick={() => synthAudio.playSwitchPop()}
                  >
                    Clay Keycap Pop
                  </button>
                </div>
              </section>
            </motion.div>
          )}
        </AnimatePresence>
      </main>
    </div>
  );
}
