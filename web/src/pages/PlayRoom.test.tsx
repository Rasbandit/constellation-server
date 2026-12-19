import { renderToString } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import type { Hint, Slot } from '../api/types';

// The live-rooms build flag is read once when the client module loads.
vi.stubGlobal('__CONSTELLATION_ADMIN_API__', true);

const { liveRooms } = await import('../api/client');
const { MyProgress } = await import('./PlayRoom');

const slot = { slot: 1, name: 'Ann', status: 'playing', checksDone: 1, checksTotal: 10, itemsReceived: 0, hintPoints: null } as unknown as Slot;
const hints = [
  { id: '2:5', finding: 2, receiving: 1, item: 'Ocarina', flag: 'progression', location: 'Chest', status: 'unspecified' },
  { id: '1:6', finding: 1, receiving: 2, item: 'Bow', flag: 'useful', location: 'Cave', status: 'priority' },
] as unknown as Hint[];

describe('MyProgress in a live room', () => {
  it('shows the open hints now that live rooms load them', () => {
    expect(liveRooms).toBe(true);
    const html = renderToString(<MyProgress slot={slot} hints={hints} />);
    expect(html).toContain('Hints open');
    expect(html).toContain('1 for others in your world');
  });
});
