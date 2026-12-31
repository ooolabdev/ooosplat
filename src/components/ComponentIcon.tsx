const symbols = {
  shared: <><rect x="2.5" y="3.5" width="19" height="7" rx="2" fill="currentColor" fillOpacity=".1"/><rect x="2.5" y="13.5" width="19" height="7" rx="2" fill="currentColor" fillOpacity=".1"/><path d="M6 7h.6M6 17h.6M14 7h4m-4 10h4"/></>,
  media: <><rect x="2.6" y="4.2" width="18.8" height="15.6" rx="3" fill="currentColor" fillOpacity=".09"/><path d="M6.2 4.4v15.2m11.6-15.2v15.2M3 8.4h3M3 12h3M3 15.6h3m12-7.2h3M18 12h3m-3 3.6h3" strokeWidth="1.25"/><path d="m10.1 8.7 5.1 3.3-5.1 3.3z" fill="currentColor" strokeWidth=".95"/></>,
  sfm: <><path d="M3.1 8.4V6.9a1.6 1.6 0 0 1 1.6-1.6h3.1l1.5-2h5.4l1.5 2h3.1a1.6 1.6 0 0 1 1.6 1.6v1.5M3.1 14.6v2.7A1.7 1.7 0 0 0 4.8 19h3.1m8.2 0h3.1a1.7 1.7 0 0 0 1.7-1.7v-2.7"/><path d="m3 11.5 9 8.8 9-8.8M3 11.5 12 8l9 3.5" opacity=".43" strokeDasharray="1.1 2"/><circle cx="12" cy="12.1" r="4.1" fill="currentColor" fillOpacity=".16"/><g stroke="none" fill="currentColor"><circle cx="3" cy="11.5" r="1.4"/><circle cx="21" cy="11.5" r="1.4"/><circle cx="12" cy="20.2" r="1.4"/><circle cx="12" cy="12.1" r="1.7"/></g></>,
  train: <><g fill="currentColor" stroke="none" transform="rotate(-33 12 12)"><ellipse cx="12" cy="12" rx="10.7" ry="3.4" opacity=".18"/><ellipse cx="12.2" cy="12" rx="7.9" ry="1.9"/><ellipse cx="10" cy="6.8" rx="5.5" ry="1.65" opacity=".78"/><ellipse cx="13.3" cy="17.2" rx="4.6" ry="1.55" opacity=".8"/><circle cx="18.8" cy="6.6" r="1.4"/><circle cx="5.3" cy="17.1" r="1.3"/><circle cx="10" cy="2.7" r=".85" opacity=".67"/><circle cx="19.8" cy="17.1" r=".85" opacity=".63"/><circle cx="12.6" cy="21.2" r=".92" opacity=".73"/></g></>,
  depth: <><path d="m2.5 12.5 9.5 5 9.5-5M2.5 16.8l9.5 5 9.5-5"/><path d="M2.5 8.2 12 3l9.5 5.2-9.5 5.1z" fill="currentColor" fillOpacity=".17"/><path d="m8.3 8.2 3.7-2 3.7 2-3.7 2z" fill="currentColor" stroke="none"/></>,
  sam: <><path d="M8 3H4.8A1.8 1.8 0 0 0 3 4.8V8m13-5h3.2A1.8 1.8 0 0 1 21 4.8V8M3 16v3.2A1.8 1.8 0 0 0 4.8 21H8m8 0h3.2a1.8 1.8 0 0 0 1.8-1.8V16" strokeDasharray="2.4 2.4"/><path d="M6.2 17.8a5.8 5.1 0 0 1 11.6 0z" fill="currentColor" fillOpacity=".22"/><circle cx="12" cy="9.1" r="3.2" fill="currentColor" fillOpacity=".22"/></>,
  dino: <><path d="M7.6 3.1H4.9a1.8 1.8 0 0 0-1.8 1.8v2.7m13.3-4.5h2.7a1.8 1.8 0 0 1 1.8 1.8v2.7M3.1 16.4v2.7a1.8 1.8 0 0 0 1.8 1.8h2.7m8.8 0h2.7a1.8 1.8 0 0 0 1.8-1.8v-2.7"/><rect x="6" y="7" width="12" height="10" rx="1.5" fill="currentColor" fillOpacity=".13"/><circle cx="12" cy="12" r="2" fill="currentColor" stroke="none"/></>,
};

export function ComponentIcon({ kind }: { kind: keyof typeof symbols }) {
  return <span className="part-symbol" aria-hidden="true">
    <svg viewBox="0 0 24 24" width="22" height="22" stroke="currentColor" fill="none"
      strokeWidth={1.65} strokeLinecap="round" strokeLinejoin="round">{symbols[kind]}</svg>
  </span>;
}
