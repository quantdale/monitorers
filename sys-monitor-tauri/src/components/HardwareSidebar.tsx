import { memo, useEffect, useRef } from 'react';
import { motion } from 'motion/react';
import { useFocusBoundary } from '../hooks/useFocusBoundary';
import {
  DndContext,
  closestCenter,
  type DragEndEvent,
} from '@dnd-kit/core';
import {
  SortableContext,
  arrayMove,
  verticalListSortingStrategy,
} from '@dnd-kit/sortable';
import {
  Cpu,
  HardDrive,
  MemoryStick,
  Monitor,
  Network,
} from 'lucide-react';
import type { HardwareProfile, HardwareProfileState } from '../hooks/useHardwareProfile';
import { useSettings } from '../hooks/useSettings';
import { useCardSensors } from '../hooks/useCardSensors';
import { cardDropTarget } from '../cardDropTarget';
import { migrateLegacyGpuCardOrder } from '../cardIdentity';
import { SortableSidebarCard } from './SortableSidebarCard';
import { formatGigabytes } from '../cards/formatters';
import {
  cardShell,
  controlShell,
  cpuSeries,
  memorySeries,
  netDownSeries,
  diskSeries,
  gpuSeries,
  dangerText,
  divider,
  fontSans,
  radius,
  surfaceSunken,
  textMuted,
  textPrimary,
  type,
} from '../design/tokens';
import { SIDEBAR_WIDTH_PX } from '../sidebarLayout';
import { fadeSwap, springPop, staggerParent } from '../design/motion';
import { Button } from './Controls';

const SIDEBAR_WIDTH = SIDEBAR_WIDTH_PX;
const cardStyle: React.CSSProperties = {
  ...cardShell,
  padding: 14,
  borderRadius: radius.card,
  backgroundImage: 'linear-gradient(145deg, rgba(255,255,255,0.025), transparent)',
};
const titleStyle: React.CSSProperties = {
  fontSize: type.micro,
  fontWeight: 700,
  color: textMuted,
  textTransform: 'uppercase' as const,
  letterSpacing: '0.07em',
  marginBottom: 8,
  display: 'flex',
  alignItems: 'center',
  gap: 6,
};
const rowStyle: React.CSSProperties = {
  display: 'flex',
  justifyContent: 'space-between',
  alignItems: 'center',
  fontSize: type.label,
  marginTop: 5,
};
const labelStyle: React.CSSProperties = { color: textMuted };
const valueStyle: React.CSSProperties = { color: textPrimary, fontWeight: 500 };
/** Long model names must wrap inside the 220px rail instead of painting out of the card. */
const wrappedValueStyle: React.CSSProperties = {
  ...valueStyle,
  minWidth: 0,
  maxWidth: '62%',
  textAlign: 'right',
  overflowWrap: 'anywhere',
  wordBreak: 'break-word',
};

function cpuVendorDisplay(v: string): string {
  const lower = v.toLowerCase();
  if (lower === 'intel') return 'Intel';
  if (lower === 'amd') return 'AMD';
  return 'Unknown';
}

function gpuVendorDisplay(vendor: string): string {
  switch (vendor) {
    case 'Nvidia': return 'NVIDIA';
    case 'Intel': return 'Intel';
    case 'Amd': return 'AMD';
    default: return vendor || 'Unknown';
  }
}

function gpuKindDisplay(kind: string): string {
  switch (kind) {
    case 'Discrete': return 'Discrete (dGPU)';
    case 'Integrated': return 'Integrated (iGPU)';
    default: return kind || 'Unknown';
  }
}

function diskKindDisplay(kind: string): string {
  switch (kind) {
    case 'Ssd': return 'SSD';
    case 'Hdd': return 'HDD';
    case 'Nvme': return 'NVMe';
    default: return kind || 'Unknown';
  }
}

export function defaultSidebarCardOrder(profile: HardwareProfile): string[] {
  return [
    'sb_cpu',
    ...profile.gpus.map((gpu) => `sb_gpu_${gpu.key}`),
    'sb_memory',
    ...profile.disks.map((disk) => `sb_disk_${disk.key}`),
    'sb_network',
  ];
}

/**
 * Merge a saved sidebar card order with the current default ids.
 * IDs are keyed by the backend's stable hardware identity. Legacy positional
 * ids cannot be mapped safely after enumeration reordering, so they are
 * discarded and the current stable ids are appended in deterministic profile
 * order rather than attaching an old position to a different device.
 */
export function migrateLegacySidebarCardOrder(current: string[], profile?: HardwareProfile): string[] {
  void profile;
  return current.filter((id) => !/^sb_(?:gpu|disk)_\d+$/.test(id));
}

/**
 * Non-destructive PERSISTED merge (mirror of the dashboard's
 * `mergeNewCardIds`): migrates legacy positional ids away and appends newly
 * discovered ids, but KEEPS saved stable ids that the current discovery pass
 * did not enumerate. Rendering filters by what is actually present; the
 * store must not, or a transient discovery gap (e.g. Windows materializes
 * GPU Engine counters lazily) would permanently rewrite the user's
 * arrangement out of settings.json.
 */
export function persistSidebarCardOrder(current: string[], defaultIds: string[]): string[] {
  const gpus = defaultIds.filter((id) => id.startsWith('sb_gpu_')).map((id) => ({ key: id.slice('sb_gpu_'.length), name: '' }));
  const migrated = migrateLegacyGpuCardOrder(migrateLegacySidebarCardOrder(current), gpus, 'sb_gpu_');
  const seen = new Set(migrated);
  const merged = [...migrated];
  for (const id of defaultIds) {
    if (!seen.has(id)) {
      merged.push(id);
      seen.add(id);
    }
  }
  return merged;
}

export function mergeSidebarCardOrder(
  current: string[],
  defaultIds: string[],
  profile?: HardwareProfile
): string[] {
  void profile;
  return persistSidebarCardOrder(current, defaultIds).filter((id) => defaultIds.includes(id));
}

/**
 * Merge a drag result with the previously-saved order WITHOUT dropping ids
 * that were temporarily undiscovered at drag time (ghost devices): the moved
 * rendered sequence wins for present devices, ghosts keep their store
 * presence appended so the arrangement survives transient discovery gaps.
 */
export function mergeDraggedSidebarOrder(
  movedRendered: string[],
  previouslySaved: string[],
  renderedBefore: string[]
): string[] {
  const ghosts = previouslySaved.filter((id) => !renderedBefore.includes(id));
  return [...movedRendered, ...ghosts];
}

interface Props {
  open: boolean;
  /** Narrow windows present the rail as a fixed drawer so it does not crush the dashboard. */
  overlay?: boolean;
  onClose?: () => void;
  profileState?: HardwareProfileState;
  /** Kept for focused component tests and embedders that already have a profile. */
  profile?: HardwareProfile | null;
  /** The single metrics-derived value this sidebar shows (memory card's total
   *  RAM). Passing the scalar instead of the whole SlicedHistory keeps the
   *  memoized sidebar from re-rendering on every metrics tick. */
  memTotalGb?: number | null;
}

// Memoized: App re-renders every metrics tick, but every prop here is a
// primitive or a stable object (profileState is useMemo'd in
// useHardwareProfile), so the whole sidebar subtree skips those renders.
export const HardwareSidebar = memo(function HardwareSidebar({ open, overlay = false, onClose, profileState, profile: suppliedProfile, memTotalGb }: Props) {
  const panelRef = useRef<HTMLDivElement>(null);
  const { settings, save, loaded } = useSettings();
  const profile = suppliedProfile !== undefined ? suppliedProfile : profileState?.profile ?? null;
  const loading = suppliedProfile === undefined ? profileState?.loading ?? false : profile === null;
  const profileError = suppliedProfile === undefined ? profileState?.error ?? null : null;

  // Compute ordered list: merge saved order with new cards from profile
  const cardOrder = profile
    ? mergeSidebarCardOrder(settings.sidebarCardOrder ?? [], defaultSidebarCardOrder(profile), profile)
    : [];

  useEffect(() => {
    if (!loaded || !profile) return;
    const defaultIds = defaultSidebarCardOrder(profile);
    if (defaultIds.length > 0) {
      const saved = settings.sidebarCardOrder ?? [];
      const next = persistSidebarCardOrder(saved, defaultIds);
      if (settings.sidebarCardOrder === null || next.join('|') !== saved.join('|')) {
        save({ sidebarCardOrder: next });
      }
    }
  }, [loaded, profile, settings.sidebarCardOrder, save]);

  const sensors = useCardSensors();

  function handleDragEnd(event: DragEndEvent) {
    const { active } = event;
    const target = cardDropTarget(event);
    if (target != null && active.id !== target) {
      const oldIndex = cardOrder.indexOf(String(active.id));
      const newIndex = cardOrder.indexOf(String(target));
      if (oldIndex >= 0 && newIndex >= 0) {
        const moved = arrayMove(cardOrder, oldIndex, newIndex);
        save({
          sidebarCardOrder: mergeDraggedSidebarOrder(moved, settings.sidebarCardOrder ?? [], cardOrder),
        });
      }
    }
  }

  function getSidebarCardLabel(id: string): string | undefined {
    if (!profile) return undefined;
    if (id === 'sb_cpu') return 'Processor';
    if (id === 'sb_memory') return 'Memory';
    if (id === 'sb_network') return 'Network';
    if (id.startsWith('sb_gpu_')) {
      const key = id.slice('sb_gpu_'.length);
      const idx = profile.gpus.findIndex((entry) => entry.key === key);
      if (idx >= 0) {
        return profile.gpus.length > 1 ? `Graphics ${idx + 1}` : 'Graphics';
      }
      return 'Graphics';
    }
    if (id.startsWith('sb_disk_')) {
      const key = id.slice('sb_disk_'.length);
      const disk = profile.disks.find((entry) => entry.key === key);
      return `Storage ${disk?.name || key}`;
    }
    return undefined;
  }

  function renderCardContent(id: string, dragHandle: React.ReactNode): React.ReactNode {
    if (!profile) return null;
    if (id === 'sb_cpu') {
      return (
        <div style={cardStyle}>
          <div style={{ ...titleStyle, display: 'flex', alignItems: 'center', gap: 6 }}>
            {dragHandle}
            <Cpu size={16} color={cpuSeries} aria-hidden="true" />
            Processor
          </div>
          <div style={{ borderTop: divider, paddingTop: 8 }}>
            <div style={{ marginBottom: 6 }}>
              <div style={{ color: textMuted, fontSize: type.micro, marginBottom: 2 }}>Model</div>
              <div style={{ color: textPrimary, fontSize: type.label, fontWeight: 600, wordBreak: 'break-word', lineHeight: 1.4 }}>
                {profile.cpu_name}
              </div>
            </div>
            <div style={rowStyle}>
              <span style={labelStyle}>Vendor</span>
              <span style={valueStyle}>{cpuVendorDisplay(profile.cpu_vendor)}</span>
            </div>
          </div>
        </div>
      );
    }
    if (id.startsWith('sb_gpu_')) {
      const key = id.slice('sb_gpu_'.length);
      const gpu = profile.gpus.find((entry) => entry.key === key);
      if (!gpu) return null;
      const idx = profile.gpus.findIndex((entry) => entry.key === key);
      return (
        <div style={cardStyle}>
          <div style={{ ...titleStyle, display: 'flex', alignItems: 'center', gap: 6 }}>
            {dragHandle}
            <Monitor size={16} color={gpuSeries[idx % gpuSeries.length]} aria-hidden="true" />
            {profile.gpus.length > 1 ? `Graphics (${idx + 1} of ${profile.gpus.length})` : 'Graphics'}
          </div>
          <div style={{ borderTop: divider, paddingTop: 8 }}>
            <div style={rowStyle}>
              <span style={labelStyle}>Name</span>
              <span style={wrappedValueStyle}>{gpu.name}</span>
            </div>
            <div style={rowStyle}>
              <span style={labelStyle}>Vendor</span>
              <span style={valueStyle}>{gpuVendorDisplay(gpu.vendor)}</span>
            </div>
            <div style={rowStyle}>
              <span style={labelStyle}>Type</span>
              <span style={valueStyle}>{gpuKindDisplay(gpu.kind)}</span>
            </div>
          </div>
        </div>
      );
    }
    if (id === 'sb_memory') {
      return (
        <div style={cardStyle}>
          <div style={{ ...titleStyle, display: 'flex', alignItems: 'center', gap: 6 }}>
            {dragHandle}
            <MemoryStick size={16} color={memorySeries} aria-hidden="true" />
            Memory
          </div>
          <div style={{ borderTop: divider, paddingTop: 8 }}>
            <div style={rowStyle}>
              <span style={labelStyle}>Total RAM</span>
              <span style={{ ...valueStyle, fontVariantNumeric: 'tabular-nums' }}>
                {memTotalGb != null && formatGigabytes(memTotalGb) !== '—'
                  ? `${formatGigabytes(memTotalGb)} GB`
                  : '—'}
              </span>
            </div>
          </div>
        </div>
      );
    }
    if (id.startsWith('sb_disk_')) {
      const key = id.slice('sb_disk_'.length);
      const disk = profile.disks.find((entry) => entry.key === key);
      if (!disk) return null;
      return (
        <div style={cardStyle}>
          <div style={{ ...titleStyle, display: 'flex', alignItems: 'center', gap: 6 }}>
            {dragHandle}
            <HardDrive size={16} color={diskSeries[0]} aria-hidden="true" />
            Storage
          </div>
          <div style={{ borderTop: divider, paddingTop: 8 }}>
            <div style={{ ...rowStyle, marginTop: 0 }}>
              <span style={labelStyle}>Name</span>
              <span style={wrappedValueStyle}>{disk.name}</span>
            </div>
            <div style={rowStyle}>
              <span style={labelStyle}>Type</span>
              <span style={valueStyle}>{diskKindDisplay(disk.kind)}</span>
            </div>
          </div>
        </div>
      );
    }
    if (id === 'sb_network') {
      return (
        <div style={cardStyle}>
          <div style={{ ...titleStyle, display: 'flex', alignItems: 'center', gap: 6 }}>
            {dragHandle}
            <Network size={16} color={netDownSeries} aria-hidden="true" />
            Network
          </div>
          <div style={{ borderTop: divider, paddingTop: 8 }}>
            <div style={{ ...rowStyle, marginTop: 0 }}>
              <span style={labelStyle}>Interface</span>
              <span style={wrappedValueStyle}>Not reported by this host</span>
            </div>
          </div>
        </div>
      );
    }
    return null;
  }

  const drawer = overlay && open;

  useFocusBoundary(drawer, panelRef);

  return (
    <div
      id="hardware-sidebar"
      ref={panelRef}
      tabIndex={-1}
      inert={!open ? true : undefined}
      role={drawer ? 'dialog' : 'complementary'}
      aria-modal={drawer ? true : undefined}
      aria-label="Hardware info"
      data-sidebar-presentation={overlay ? 'overlay' : 'push'}
      style={{
        width: open ? SIDEBAR_WIDTH : 0,
        flexShrink: 0,
        overflow: 'hidden',
        // `visibility` (discrete, but interpolated as "visible until the
        // transition ends") keeps the collapse animated while removing the
        // closed sidebar's controls and status text from the accessibility tree
        // and the tab order. Collapsing by width alone leaves both reachable.
        visibility: open ? 'visible' : 'hidden',
        // Push mode keeps the width/visibility transition so a collapsing rail
        // stays out of the tab order only once the animation ends. Overlay snaps:
        // a width animation from 0 clips the Close control and focus() misses it.
        transition: overlay ? 'none' : 'width 260ms cubic-bezier(0.22, 1, 0.36, 1), visibility 260ms ease',
        background: surfaceSunken,
        borderRight: open ? divider : 'none',
        display: 'flex',
        flexDirection: 'column',
        fontFamily: fontSans,
        // Overlay is taken out of flow so the dashboard keeps the width it has
        // when the rail is closed. Push mode stays an in-flow flex sibling.
        ...(overlay ? { position: 'fixed', top: 0, bottom: 0, left: 0, zIndex: 40 } : {}),
      }}
    >
      <div
        style={{
          width: SIDEBAR_WIDTH,
          minHeight: 0,
          overflowY: 'auto',
          padding: 12,
          display: 'flex',
          flexDirection: 'column',
          gap: 8,
        }}
      >
        {open && (
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
            <span style={{ fontSize: 17, fontWeight: 700, color: textPrimary, padding: '8px 0', letterSpacing: '-0.02em' }}>Hardware</span>
            {drawer && (
              <motion.button
                type="button"
                data-testid="hardware-sidebar-close"
                aria-label="Close hardware info"
                onClick={onClose}
                whileHover={{ y: -1 }}
                whileTap={{ scale: 0.94 }}
                transition={springPop}
                style={{ ...controlShell, padding: '4px 10px', fontSize: type.micro, fontWeight: 700, borderRadius: radius.chip }}
              >
                Close
              </motion.button>
            )}
          </div>
        )}
        {profileError && (
          <div role="alert" style={{ color: dangerText, fontSize: type.label, padding: 8 }}>
            <div>Hardware detection failed — {profileError}</div>
            {profileState && <div style={{ marginTop: 10 }}><Button onClick={profileState.retry}>Retry</Button></div>}
          </div>
        )}
        {profile === null && loading ? (
          <div role="status" aria-live="polite" style={{ color: textMuted, fontSize: type.label, padding: 8 }}>
            Detecting hardware…
            <div aria-hidden="true" style={{ marginTop: 14, display: 'flex', flexDirection: 'column', gap: 10 }}>
              <div className="skeleton" style={{ height: 64, borderRadius: radius.control }} />
              <div className="skeleton" style={{ height: 64, borderRadius: radius.control }} />
            </div>
          </div>
        ) : profile === null ? (
          <div role="status" style={{ color: textMuted, fontSize: type.label, padding: 8 }}>
            No hardware profile is available yet.
          </div>
        ) : profile !== null ? (
          <DndContext sensors={sensors} collisionDetection={closestCenter} onDragEnd={handleDragEnd}>
            <SortableContext items={cardOrder} strategy={verticalListSortingStrategy}>
              {/* Staggered entrance: the rail assembles itself rather than
                  appearing all at once. */}
              <motion.div variants={staggerParent(0.04)} initial="hidden" animate="visible" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
                {cardOrder.map((id) => (
                  <motion.div key={id} variants={fadeSwap}>
                    <SortableSidebarCard id={id} label={getSidebarCardLabel(id)}>
                      {(dragHandle) => renderCardContent(id, dragHandle)}
                    </SortableSidebarCard>
                  </motion.div>
                ))}
              </motion.div>
            </SortableContext>
          </DndContext>
        ) : null}
      </div>
    </div>
  );
});
