// Windows opens WSL files via the UNC provider. Preserve the chosen provider,
// distribution and case. Never resolve a Linux path against the default distro.
export function wslDistribution(path: string) {
  return (
    /^(?:\\\\\?\\UNC\\|\\\\)wsl(?:\.localhost|\$)\\([^\\]+)\\.+/i.exec(
      path,
    )?.[1] ?? ""
  );
}
