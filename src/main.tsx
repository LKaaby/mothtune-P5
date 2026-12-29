import { createRoot } from 'react-dom/client';
import App from './App';
import { boot } from './lib/store';
import '@fontsource/anton/400.css';
import '@fontsource/archivo-black/400.css';
import './styles.css';
import './theme/redline.css';
import './theme/redline-panels.css';
import './theme/redline-pages.css';
import './theme/redline-windows.css';

boot();
createRoot(document.getElementById('root')!).render(<App />);
