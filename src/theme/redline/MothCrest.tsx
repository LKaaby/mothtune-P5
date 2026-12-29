// Original moth-mask crest for the Redline theme: paper wings, red eyes,
// yellow antenna tips. Drawn for this fork (not an Atlus / Persona asset).
export function MothCrest({ className = '' }: { className?: string }) {
  return (
    <svg className={'rd-crest ' + className} viewBox="0 0 40 40" aria-hidden="true">
      <path d="M20 11.5 C18.5 6.5 14 3.5 9 4.5" fill="none" stroke="#f5f1e6" strokeWidth="2.2" strokeLinecap="round" />
      <path d="M20 11.5 C21.5 6.5 26 3.5 31 4.5" fill="none" stroke="#f5f1e6" strokeWidth="2.2" strokeLinecap="round" />
      <circle cx="8.5" cy="4.6" r="1.8" fill="#ffd400" />
      <circle cx="31.5" cy="4.6" r="1.8" fill="#ffd400" />
      <path
        d="M3.5 21 C3.5 14.5 10 10.5 20 15.5 C30 10.5 36.5 14.5 36.5 21 C36.5 28.5 29.5 32.5 22.5 27.5 L20 25.5 L17.5 27.5 C10.5 32.5 3.5 28.5 3.5 21 Z"
        fill="#f5f1e6"
      />
      <path d="M8.5 20.6 C10 17.8 14.2 17.6 16.8 20 C14.4 22.8 10.4 22.9 8.5 20.6 Z" fill="#e60012" />
      <path d="M31.5 20.6 C30 17.8 25.8 17.6 23.2 20 C25.6 22.8 29.6 22.9 31.5 20.6 Z" fill="#e60012" />
    </svg>
  );
}
