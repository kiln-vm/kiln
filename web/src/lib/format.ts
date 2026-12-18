export function clock(ms: number): string {
  const d = new Date(ms);
  const today = new Date();
  const time = d.toLocaleTimeString('zh-CN', { hour12: false });
  if (d.toDateString() === today.toDateString()) return time;
  return `${d.getMonth() + 1}-${String(d.getDate()).padStart(2, '0')} ${time}`;
}

export function duration(secs: number): string {
  const d = Math.floor(secs / 86400);
  const h = Math.floor((secs % 86400) / 3600);
  const m = Math.floor((secs % 3600) / 60);
  if (d > 0) return `${d} 天 ${h} 小时`;
  if (h > 0) return `${h} 小时 ${m} 分`;
  return `${m} 分钟`;
}

export function gib(mib: number): string {
  return `${(mib / 1024).toFixed(1)} GiB`;
}
