import '@fontsource-variable/inter/wght.css';
import './styles/tokens.css';
import './styles/moderator.css';
import { bootstrapModeratorApp } from './moderator/app';
import { hydrateIcons } from './ui/icons';
import { initThemeToggle } from './ui/theme';

hydrateIcons();
initThemeToggle('btn-mod-theme', 'mod-theme-icon');
void bootstrapModeratorApp();
