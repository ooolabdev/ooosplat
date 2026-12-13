const units = ["B", "KiB", "MiB", "GiB"];

export function formatFileSize(bytes: number, locale: string): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "—";
  let unit = 0;
  let value = bytes === 0 ? 0 : bytes;
  // Promote at the displayed precision, but never scale an already rounded value.
  while (unit < units.length - 1 && Math.round(value * 10) >= 1024 * 10) {
    unit += 1;
    value = bytes / 1024 ** unit;
  }
  return `${new Intl.NumberFormat(locale, { maximumFractionDigits: 1 }).format(value)} ${units[unit]}`;
}
