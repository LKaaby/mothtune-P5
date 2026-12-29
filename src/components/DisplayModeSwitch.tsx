// Grid / hybrid / list: one choice shared by every page.
import { DisplayMode, useStore } from '../lib/store';
import { Segmented } from './ui';

export function DisplayModeSwitch() {
  const mode = useStore((s) => s.ui.displayMode);
  const setUi = useStore((s) => s.setUi);
  return (
    <Segmented
      value={mode}
      options={[
        { value: 'grid', icon: 'grid', title: 'Grid (Ctrl+1)' },
        { value: 'hybrid', icon: 'hybrid', title: 'Hybrid — several tracks per line (Ctrl+2)' },
        { value: 'list', icon: 'list', title: 'List (Ctrl+3)' },
      ]}
      onChange={(m: DisplayMode) => setUi({ displayMode: m })}
    />
  );
}
