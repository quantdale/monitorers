import { useSortable } from '@dnd-kit/sortable';
import { CSS } from '@dnd-kit/utilities';
import { GripVertical } from 'lucide-react';
import { textFaint } from '../design/tokens';

interface Props {
  id: string;
  label?: string;
  children: (dragHandle: React.ReactNode) => React.ReactNode;
}

export function SortableSidebarCard({ id, label, children }: Props) {
  const {
    attributes,
    listeners,
    setNodeRef,
    transform,
    transition,
    isDragging,
  } = useSortable({ id });

  const style: React.CSSProperties = {
    transform: CSS.Transform.toString(transform),
    transition,
    opacity: isDragging ? 0.5 : 1,
  };

  const dragLabel = label ? `Reorder ${label} card` : 'Drag to reorder';

  const dragHandle = (
    <button
      type="button"
      className="sidebar-drag-handle"
      {...attributes}
      {...listeners}
      aria-label={dragLabel}
      style={{
        padding: '0 2px',
        cursor: 'grab',
        color: textFaint,
        display: 'flex',
        alignItems: 'center',
        flexShrink: 0,
        background: 'transparent',
        border: 0,
        borderRadius: 6,
        transition: 'color 160ms ease',
      }}
      title={dragLabel}
    >
      <GripVertical size={14} aria-hidden="true" />
    </button>
  );

  return (
    <div ref={setNodeRef} style={style} data-sb-id={id}>
      {children(dragHandle)}
    </div>
  );
}
