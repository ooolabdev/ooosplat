// Tauri bundles the ordinary Cargo targets. The e2e feature builds a separate
// set so a native test never launches or replaces an installed client.
export const desktopBinaries = Object.freeze({
  gui: 'ooo-splat',
  cli: 'ooosplat',
  legacyCli: 'splatstudio',
});

export const e2eBinaries = Object.freeze(Object.fromEntries(
  Object.entries(desktopBinaries).map(([role, name]) => [role, name + '-e2e']),
));

export const cargoBinArgs = binaries => Object.values(binaries).flatMap(name => ['--bin', name]);
