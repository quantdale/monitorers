import React, { useMemo, useState } from 'react';
import { motion, AnimatePresence } from 'motion/react';
import { Flame, Heart, Sparkles, Wind, Zap, Palette } from 'lucide-react';
import type { PulseTelemetryState, WorkloadPreset } from '../usePulseTelemetry';
import { synthAudio } from '../synthAudio';

export interface EngineRoomStageProps {
  telemetry: PulseTelemetryState;
}

interface VoltMood {
  badge: string;
  aura: string;
  speech: string;
  emoji: string;
}

const WORKLOAD_BUTTONS: {
  id: WorkloadPreset;
  label: string;
  hint: string;
  color: string;
  icon: React.ReactNode;
}[] = [
  {
    id: 'breeze',
    label: 'Breeze',
    hint: 'Whisper cool',
    color: '#12B886',
    icon: <Wind size={15} />,
  },
  {
    id: 'creative',
    label: 'Creative',
    hint: 'Studio groove',
    color: '#2B6CB0',
    icon: <Palette size={15} />,
  },
  {
    id: 'turbo',
    label: 'Turbo',
    hint: 'Full forge',
    color: '#FF5A1F',
    icon: <Zap size={15} />,
  },
  {
    id: 'spike',
    label: 'Spike!',
    hint: 'Thermal burst',
    color: '#F59F00',
    icon: <Flame size={15} />,
  },
];

/**
 * Cinematic Engine Room hero stage featuring:
 * - /art/hero_engine_room.jpg backdrop with tactile workshop glass overlays
 * - Interactive pettable mascot Volt (/art/mascot_volt.jpg) with dynamic mood & speech
 * - Dimensional /art/badge_cpu_core.jpg & /art/badge_gpu_forge.jpg hardware reactor cards
 * - Tactile Teenage-Engineering Workload Toy buttons (Breeze / Creative / Turbo / Spike!)
 */
export const EngineRoomStage: React.FC<EngineRoomStageProps> = ({ telemetry }) => {
  const [petCount, setPetCount] = useState(0);
  const [petBurstKey, setPetBurstKey] = useState(0);
  const [customSpeech, setCustomSpeech] = useState<string | null>(null);

  const voltMood = useMemo<VoltMood>(() => {
    const load = Math.max(telemetry.cpuPct, telemetry.gpuPct);
    const temp = Math.max(telemetry.cpuTempC, telemetry.gpuTempC);

    if (temp >= 82 || load >= 90) {
      return {
        badge: 'TOASTY REACTOR!',
        aura: '#FF5A1F',
        speech: 'Whoa! Turbines spinning at max RPM — feel that warm silicon glow!',
        emoji: '🔥',
      };
    }
    if (load >= 68 || temp >= 70) {
      return {
        badge: 'OVERCLOCKED',
        aura: '#F59F00',
        speech: 'Forge pistons locked in! Crunching frames like butter.',
        emoji: '⚡',
      };
    }
    if (load >= 35) {
      return {
        badge: 'IN THE GROOVE',
        aura: '#2B6CB0',
        speech: 'Smooth harmonic hum across all 16 channels. Ready to create!',
        emoji: '🎛️',
      };
    }
    return {
      badge: 'ZEN PURRING',
      aura: '#12B886',
      speech: 'Cool ceramic breeze in the workshop. Tap me for a lucky chime!',
      emoji: '✨',
    };
  }, [telemetry.cpuPct, telemetry.gpuPct, telemetry.cpuTempC, telemetry.gpuTempC]);

  const handlePetVolt = () => {
    const isHot = telemetry.cpuTempC >= 80;
    synthAudio.playThermalChime(isHot);
    setPetCount((c) => c + 1);
    setPetBurstKey((k) => k + 1);
    const quips = [
      'Bzz-purr! Thanks for the high-voltage head pat!',
      'Volt morale +100%! Fans humming a happy fifth.',
      'Careful, my capacitors are ticklish!',
      'Workshop morale peak! Let us ship something iconic.',
    ];
    setCustomSpeech(quips[petCount % quips.length]);
    window.setTimeout(() => {
      setCustomSpeech(null);
    }, 3200);
  };

  const handleWorkloadClick = (preset: WorkloadPreset) => {
    if (telemetry.sourceMode === 'live') {
      telemetry.setSourceMode('sim');
    }
    telemetry.setWorkload(preset);
    if (preset === 'spike') {
      synthAudio.playTurboHum(1.0);
    } else if (preset === 'turbo') {
      synthAudio.playTurboHum(0.75);
    } else if (preset === 'creative') {
      synthAudio.playTurboHum(0.42);
    } else {
      synthAudio.playThermalChime(false);
    }
  };

  const primaryGpu = telemetry.gpus[0];

  return (
    <section className="pl-stage">
      {/* Cinematic Engine Room Hero */}
      <div className="pl-hero-banner">
        <img
          src="/art/hero_engine_room.jpg"
          alt="Pulse Lab Engine Room"
          className="pl-hero-art"
        />
        <div className="pl-hero-scrim" />

        <div className="pl-hero-content">
          <div className="pl-hero-left">
            <div className="pl-hero-kicker">
              <span className="pl-pulse-dot" />
              <span>
                {telemetry.sourceMode === 'live' && telemetry.isNativeTauri
                  ? 'LIVE TAURI ENGINE ROOM'
                  : 'INTERACTIVE LIVING MACHINE SIMULATOR'}
              </span>
            </div>
            <h1 className="pl-hero-title">Pulse Lab Observatory</h1>
            <p className="pl-hero-subtitle">
              Your tactile silicon workshop — watch cores dance, bend the thermal curve, and pet Volt.
            </p>

            {/* Tactile Workload Toy Deck */}
            <div className="pl-toy-deck" role="group" aria-label="Workload Toy Controls">
              <div className="pl-toy-label">WORKLOAD TOY</div>
              <div className="pl-toy-buttons">
                {WORKLOAD_BUTTONS.map((btn) => {
                  const isActive =
                    telemetry.sourceMode === 'sim' && telemetry.workload === btn.id;
                  return (
                    <motion.button
                      key={btn.id}
                      type="button"
                      whileHover={{ y: -2 }}
                      whileTap={{ y: 2, scale: 0.96 }}
                      className={`pl-keycap ${isActive ? 'is-active' : ''}`}
                      style={{ '--key-accent': btn.color } as React.CSSProperties}
                      onClick={() => handleWorkloadClick(btn.id)}
                    >
                      <span className="pl-keycap-led" />
                      <span className="pl-keycap-icon">{btn.icon}</span>
                      <span className="pl-keycap-text">
                        <strong>{btn.label}</strong>
                        <small>{btn.hint}</small>
                      </span>
                    </motion.button>
                  );
                })}
              </div>
            </div>
          </div>

          {/* Interactive Pettable Mascot Volt */}
          <div className="pl-volt-stage">
            <motion.button
              type="button"
              className="pl-volt-card"
              onClick={handlePetVolt}
              whileHover={{ scale: 1.03, rotate: -1 }}
              whileTap={{ scale: 0.94, rotate: 2 }}
              transition={{ type: 'spring', stiffness: 420, damping: 18 }}
              style={{ '--volt-aura': voltMood.aura } as React.CSSProperties}
            >
              <div className="pl-volt-aura" aria-hidden="true" />
              <div className="pl-volt-avatar-ring">
                <img
                  src="/art/mascot_volt.jpg"
                  alt="Volt the Pulse Lab Mascot"
                  className="pl-volt-img"
                />
                <AnimatePresence>
                  {petBurstKey > 0 && (
                    <motion.span
                      key={petBurstKey}
                      className="pl-volt-heart"
                      initial={{ opacity: 0, y: 10, scale: 0.5 }}
                      animate={{ opacity: [0, 1, 0], y: -38, scale: 1.2 }}
                      exit={{ opacity: 0 }}
                      transition={{ duration: 0.85 }}
                    >
                      <Heart size={18} fill="currentColor" />
                    </motion.span>
                  )}
                </AnimatePresence>
              </div>

              <div className="pl-volt-meta">
                <span className="pl-volt-mood-badge">
                  <span>{voltMood.emoji}</span>
                  <span>{voltMood.badge}</span>
                </span>
                <div className="pl-volt-name">
                  Volt · Chief Gremlin
                  <span className="pl-volt-pets">
                    <Sparkles size={12} /> {petCount} pets
                  </span>
                </div>
                <p className="pl-volt-speech">{customSpeech ?? voltMood.speech}</p>
              </div>
            </motion.button>
          </div>
        </div>
      </div>

      {/* Dimensional Hardware Reactor Cards */}
      <div className="pl-reactor-pair">
        <div className="pl-reactor-card">
          <div className="pl-reactor-badge-frame">
            <img
              src="/art/badge_cpu_core.jpg"
              alt="CPU Core Reactor"
              className="pl-reactor-img"
            />
          </div>
          <div className="pl-reactor-info">
            <div className="pl-eyebrow">COMPUTE REACTOR · CPU</div>
            <div className="pl-reactor-name">{telemetry.cpuName}</div>
            <div className="pl-reactor-metrics">
              <span>
                LOAD <strong>{Math.round(telemetry.cpuPct)}%</strong>
              </span>
              <span>
                TEMP <strong>{Math.round(telemetry.cpuTempC)}°C</strong>
              </span>
              <span>
                CORES <strong>{telemetry.cores.length}</strong>
              </span>
            </div>
            <div className="pl-meter-track">
              <div
                className="pl-meter-fill"
                style={{
                  width: `${Math.min(100, telemetry.cpuPct)}%`,
                  background: 'var(--pl-accent-cpu)',
                }}
              />
            </div>
          </div>
        </div>

        <div className="pl-reactor-card">
          <div className="pl-reactor-badge-frame">
            <img
              src="/art/badge_gpu_forge.jpg"
              alt="GPU Forge Reactor"
              className="pl-reactor-img"
            />
          </div>
          <div className="pl-reactor-info">
            <div className="pl-eyebrow">GRAPHICS FORGE · GPU</div>
            <div className="pl-reactor-name">{telemetry.gpuName}</div>
            <div className="pl-reactor-metrics">
              <span>
                UTIL <strong>{Math.round(telemetry.gpuPct)}%</strong>
              </span>
              <span>
                TEMP <strong>{Math.round(telemetry.gpuTempC)}°C</strong>
              </span>
              <span>
                {primaryGpu?.powerW != null ? (
                  <>
                    POWER <strong>{Math.round(primaryGpu.powerW)}W</strong>
                  </>
                ) : (
                  <>
                    VENDOR <strong>{(primaryGpu?.vendor ?? 'GPU').toUpperCase()}</strong>
                  </>
                )}
              </span>
            </div>
            <div className="pl-meter-track">
              <div
                className="pl-meter-fill"
                style={{
                  width: `${Math.min(100, telemetry.gpuPct)}%`,
                  background: 'var(--pl-accent-gpu)',
                }}
              />
            </div>
          </div>
        </div>
      </div>
    </section>
  );
};
