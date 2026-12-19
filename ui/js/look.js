'use strict';
// Themes and the window look.
/* ================================================================ themes */
const T = {
  mocha:      { name: 'Mocha', dark: 1, base: '1e1e2e', mantle: '181825', crust: '11111b', s0: '313244', s1: '45475a', s2: '585b70', o0: '6c7086', o1: '7f849c', o2: '9399b2', text: 'cdd6f4', st1: 'bac2de', st0: 'a6adc8', blue: '89b4fa', mauve: 'cba6f7', lavender: 'b4befe', sapphire: '74c7ec', sky: '89dceb', teal: '94e2d5', green: 'a6e3a1', yellow: 'f9e2af', peach: 'fab387', red: 'f38ba8', pink: 'f5c2e7' },
  macchiato:  { name: 'Macchiato', dark: 1, base: '24273a', mantle: '1e2030', crust: '181926', s0: '363a4f', s1: '494d64', s2: '5b6078', o0: '6e738d', o1: '8087a2', o2: '939ab7', text: 'cad3f5', st1: 'b8c0e0', st0: 'a5adcb', blue: '8aadf4', mauve: 'c6a0f6', lavender: 'b7bdf8', sapphire: '7dc4e4', sky: '91d7e3', teal: '8bd5ca', green: 'a6da95', yellow: 'eed49f', peach: 'f5a97f', red: 'ed8796', pink: 'f5bde6' },
  frappe:     { name: 'Frappé', dark: 1, base: '303446', mantle: '292c3c', crust: '232634', s0: '414559', s1: '51576d', s2: '626880', o0: '737994', o1: '838ba7', o2: '949cbb', text: 'c6d0f5', st1: 'b5bfe2', st0: 'a5adce', blue: '8caaee', mauve: 'ca9ee6', lavender: 'babbf1', sapphire: '85c1dc', sky: '99d1db', teal: '81c8be', green: 'a6d189', yellow: 'e5c890', peach: 'ef9f76', red: 'e78284', pink: 'f4b8e4' },
  oled:       { name: 'Mocha OLED', dark: 1, base: '000000', mantle: '050508', crust: '000000', s0: '1a1a26', s1: '2c2c3e', s2: '404056', o0: '6c7086', o1: '7f849c', o2: '9399b2', text: 'cdd6f4', st1: 'bac2de', st0: 'a6adc8', blue: '89b4fa', mauve: 'cba6f7', lavender: 'b4befe', sapphire: '74c7ec', sky: '89dceb', teal: '94e2d5', green: 'a6e3a1', yellow: 'f9e2af', peach: 'fab387', red: 'f38ba8', pink: 'f5c2e7' },
  tokyo:      { name: 'Tokyo Night', dark: 1, base: '1a1b26', mantle: '16161e', crust: '111118', s0: '292e42', s1: '3b4261', s2: '414868', o0: '565f89', o1: '737aa2', o2: '828bb8', text: 'c0caf5', st1: 'a9b1d6', st0: '9aa5ce', blue: '7aa2f7', mauve: 'bb9af7', lavender: '9d7cd8', sapphire: '7dcfff', sky: '7dcfff', teal: '73daca', green: '9ece6a', yellow: 'e0af68', peach: 'ff9e64', red: 'f7768e', pink: 'ff75a0' },
  rosepine:   { name: 'Rosé Pine', dark: 1, base: '191724', mantle: '16141f', crust: '110f19', s0: '26233a', s1: '403d52', s2: '524f67', o0: '6e6a86', o1: '7f7b98', o2: '908caa', text: 'e0def4', st1: 'd0cde8', st0: 'b9b5d3', blue: '9ccfd8', mauve: 'c4a7e7', lavender: 'c4a7e7', sapphire: '9ccfd8', sky: '9ccfd8', teal: '6aa8b4', green: '95c4a8', yellow: 'f6c177', peach: 'ebbcba', red: 'eb6f92', pink: 'ebbcba', ac: 'ebbcba', ac2: 'c4a7e7' },
  nord:       { name: 'Nord', dark: 1, base: '2e3440', mantle: '2a2f3a', crust: '242933', s0: '3b4252', s1: '434c5e', s2: '4c566a', o0: '616e88', o1: '7b88a1', o2: '8a96ab', text: 'eceff4', st1: 'e5e9f0', st0: 'd8dee9', blue: '88c0d0', mauve: 'b48ead', lavender: '81a1c1', sapphire: '5e81ac', sky: '88c0d0', teal: '8fbcbb', green: 'a3be8c', yellow: 'ebcb8b', peach: 'd08770', red: 'bf616a', pink: 'b48ead', ac: '88c0d0', ac2: '81a1c1' },
  gruvbox:    { name: 'Gruvbox', dark: 1, base: '282828', mantle: '1d2021', crust: '161819', s0: '32302f', s1: '3c3836', s2: '504945', o0: '665c54', o1: '7c6f64', o2: '928374', text: 'ebdbb2', st1: 'd5c4a1', st0: 'bdae93', blue: '83a598', mauve: 'd3869b', lavender: '83a598', sapphire: '83a598', sky: '83a598', teal: '8ec07c', green: 'b8bb26', yellow: 'fabd2f', peach: 'fe8019', red: 'fb4934', pink: 'd3869b', ac: 'fabd2f', ac2: 'fe8019' },
  dracula:    { name: 'Dracula', dark: 1, base: '282a36', mantle: '21222c', crust: '191a21', s0: '343746', s1: '44475a', s2: '565970', o0: '6272a4', o1: '7280b0', o2: '8390bd', text: 'f8f8f2', st1: 'e4e4de', st0: 'cfcfc8', blue: '8be9fd', mauve: 'bd93f9', lavender: 'bd93f9', sapphire: '8be9fd', sky: '8be9fd', teal: '8be9fd', green: '50fa7b', yellow: 'f1fa8c', peach: 'ffb86c', red: 'ff5555', pink: 'ff79c6', ac: 'bd93f9', ac2: 'ff79c6' },
  latte:      { name: 'Latte', dark: 0, base: 'eff1f5', mantle: 'e6e9ef', crust: 'dce0e8', s0: 'ccd0da', s1: 'bcc0cc', s2: 'acb0be', o0: '9ca0b0', o1: '8c8fa1', o2: '7c7f93', text: '4c4f69', st1: '5c5f77', st0: '6c6f85', blue: '1e66f5', mauve: '8839ef', lavender: '7287fd', sapphire: '209fb5', sky: '04a5e5', teal: '179299', green: '40a02b', yellow: 'df8e1d', peach: 'fe640b', red: 'd20f39', pink: 'ea76cb' },
  dawn:       { name: 'Rosé Pine Dawn', dark: 0, base: 'faf4ed', mantle: 'f2e9e1', crust: 'e9dfd6', s0: 'ebe4de', s1: 'dfdad9', s2: 'cecacd', o0: '9893a5', o1: '878299', o2: '797593', text: '575279', st1: '625d84', st0: '6e6a8a', blue: '286983', mauve: '907aa9', lavender: '907aa9', sapphire: '286983', sky: '56949f', teal: '56949f', green: '3d8a6e', yellow: 'ea9d34', peach: 'd7827e', red: 'b4637a', pink: 'd7827e', ac: 'd7827e', ac2: '907aa9' },
  solarized:  { name: 'Solarized Light', dark: 0, base: 'fdf6e3', mantle: 'eee8d5', crust: 'e4ddc8', s0: 'e8e1cc', s1: 'd9d2bd', s2: 'c9c2ad', o0: '93a1a1', o1: '839496', o2: '768589', text: '073642', st1: '586e75', st0: '657b83', blue: '268bd2', mauve: '6c71c4', lavender: '6c71c4', sapphire: '268bd2', sky: '2aa198', teal: '2aa198', green: '859900', yellow: 'b58900', peach: 'cb4b16', red: 'dc322f', pink: 'd33682' },
  snow:       { name: 'Nord Snow', dark: 0, base: 'eceff4', mantle: 'e5e9f0', crust: 'd8dee9', s0: 'd8dee9', s1: 'c9d0dc', s2: 'b8c1cf', o0: '8892a5', o1: '7a849a', o2: '6b768e', text: '2e3440', st1: '3b4252', st0: '4c566a', blue: '5e81ac', mauve: '8f6f9f', lavender: '7b6fa8', sapphire: '5e81ac', sky: '4c8fa6', teal: '4f8f8d', green: '5f8a3f', yellow: 'b08a2e', peach: 'c0623a', red: 'bf616a', pink: 'a8638f' },
};
const DARK = ['mocha', 'macchiato', 'frappe', 'oled', 'tokyo', 'rosepine', 'nord', 'gruvbox', 'dracula'];
const LIGHT = ['latte', 'dawn', 'solarized', 'snow'];
const ACCENTS = ['theme', 'blue', 'sapphire', 'sky', 'teal', 'green', 'yellow', 'peach', 'red', 'pink', 'mauve', 'lavender'];
const ACCENT_NAMES = { theme: "The theme's own", blue: 'Blue', sapphire: 'Sapphire', sky: 'Sky', teal: 'Teal', green: 'Green', yellow: 'Yellow', peach: 'Peach', red: 'Red', pink: 'Pink', mauve: 'Mauve', lavender: 'Lavender' };
const sysDark = matchMedia('(prefers-color-scheme: dark)');
let S = null;        // settings
let theme = T.mocha; // active theme

function isDark() { return S.mode === 'dark' || (S.mode === 'system' && sysDark.matches); }
function applyLook() {
  if (window.vmReset) window.vmReset();
  const dark = isDark();
  theme = T[dark ? S.dark_theme : S.light_theme] || T[dark ? 'mocha' : 'latte'];
  const r = document.documentElement, st = r.style;
  for (const k of ['base', 'mantle', 'crust', 's0', 's1', 's2', 'o0', 'o1', 'o2', 'text', 'st1', 'st0', 'blue', 'mauve', 'lavender', 'sapphire', 'sky', 'teal', 'green', 'yellow', 'peach', 'red', 'pink']) st.setProperty('--' + k, '#' + theme[k]);
  const pickAc = (v, dflt) => /^#[0-9a-f]{6}$/i.test(v || '') ? v.slice(1) : v === 'theme' ? dflt : theme[v] || dflt;
  const a1 = pickAc(S.accent, theme.ac || theme.blue);
  const a2 = pickAc(S.accent2, theme.ac2 || theme.mauve);
  st.setProperty('--ac', '#' + a1); st.setProperty('--ac2', '#' + a2);
  st.setProperty('--tint', S.tint);
  st.setProperty('--fs', (13 * S.scale / 100).toFixed(2) + 'px');
  // Chromium snaps borders down to whole device pixels, so round the inverse zoom up.
  const zoom = SHELL ? (S.zoom || 100) : 100;
  st.setProperty('--edge-width', (Math.ceil(2000 / zoom) / 10) + 'px');
  r.dataset.dark = dark ? '1' : '0';
  r.dataset.radius = S.radius; r.dataset.font = S.font; r.dataset.density = S.density;
  if (S.radius === 'custom') { const px = S.radius_px ?? 12; st.setProperty('--r-card', px + 'px'); st.setProperty('--r-pop', Math.max(0, px - 2) + 'px'); st.setProperty('--r-box', Math.max(0, px - 4) + 'px'); }
  else ['--r-card', '--r-pop', '--r-box'].forEach(k => st.removeProperty(k));
  if (S.font === 'custom' && S.font_name) st.setProperty('--font', `"${S.font_name.replace(/["\\]/g, '')}","FiraCode Nerd Font","Segoe UI",system-ui,sans-serif`);
  else st.removeProperty('--font');
  r.dataset.rm = S.reduce_motion ? '1' : '0';
  // Two choices now: Glass or Solid. A saved Mica or Mica Alt counts as Glass.
  const mat = S.material === 'solid' ? 'solid' : 'acrylic';
  r.dataset.material = SHELL ? mat : 'solid';
  r.classList.toggle('custom', SHELL && S.titlebar === 'custom');
  // Only tell the window when its look really changed: each message re-applies
  // the glass and repaints the page, which flickered on every settings save.
  const lk = [dark, mat, S.titlebar, theme.base, S.tint].join('|');
  if (lk !== applyLook.sent) { applyLook.sent = lk; post({ t: 'look', dark, material: mat, titlebar: S.titlebar, bg: '#' + theme.base, tint: S.tint }); }
  // The window zooms the main page, the pop-up and the bubbles together.
  if (SHELL && !POPUP && !BUBBLE && (S.zoom || 100) !== applyLook.zoom) { applyLook.zoom = S.zoom || 100; post({ t: 'zoom', z: applyLook.zoom }); }
}
sysDark.addEventListener('change', () => S && S.mode === 'system' && (applyLook(), paintSettings()));
