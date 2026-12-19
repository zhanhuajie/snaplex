import React, { useId } from "react";

interface BrandLogoProps {
  className?: string;
}

const STAR_PATH =
  "M32 19 Q34.9 29.1 45 32 Q34.9 34.9 32 45 Q29.1 34.9 19 32 Q29.1 29.1 32 19 Z";

export const BrandLogo: React.FC<BrandLogoProps> = ({ className = "h-7 w-7" }) => {
  const uid = useId().replace(/:/g, "");
  const bracketGradId = `snaplex-bracket-${uid}`;
  const prismUlGradId = `snaplex-prism-ul-${uid}`;
  const prismLrGradId = `snaplex-prism-lr-${uid}`;
  const prismClipId = `snaplex-prism-clip-${uid}`;

  return (
    <svg
      viewBox="0 0 64 64"
      fill="none"
      xmlns="http://www.w3.org/2000/svg"
      className={className}
      aria-hidden="true"
    >
      <defs>
        <linearGradient
          id={bracketGradId}
          x1="5"
          y1="5"
          x2="59"
          y2="59"
          gradientUnits="userSpaceOnUse"
        >
          <stop offset="0%" stopColor="#0EA5E9" />
          <stop offset="50%" stopColor="#0284C7" />
          <stop offset="100%" stopColor="#2563EB" />
        </linearGradient>
        <linearGradient
          id={prismUlGradId}
          x1="19"
          y1="19"
          x2="45"
          y2="45"
          gradientUnits="userSpaceOnUse"
        >
          <stop offset="0%" stopColor="#14B8F5" />
          <stop offset="100%" stopColor="#0284C7" />
        </linearGradient>
        <linearGradient
          id={prismLrGradId}
          x1="19"
          y1="19"
          x2="45"
          y2="45"
          gradientUnits="userSpaceOnUse"
        >
          <stop offset="0%" stopColor="#1D6FE8" />
          <stop offset="100%" stopColor="#2563EB" />
        </linearGradient>
        <clipPath id={prismClipId}>
          <polygon points="0,0 64,0 0,64" />
        </clipPath>
      </defs>

      {/* Two 180-degree symmetric interlocking rounded-elbow viewfinder brackets */}
      <path
        d="M 9.5 35.5 V 17 A 7.5 7.5 0 0 1 17 9.5 H 35.5"
        stroke={`url(#${bracketGradId})`}
        strokeWidth="9"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        d="M 54.5 28.5 V 47 A 7.5 7.5 0 0 1 47 54.5 H 28.5"
        stroke={`url(#${bracketGradId})`}
        strokeWidth="9"
        strokeLinecap="round"
        strokeLinejoin="round"
      />

      {/* Central faceted 4-point AI prism star (clipped half for zero-seam crease) */}
      <path d={STAR_PATH} fill={`url(#${prismLrGradId})`} />
      <path
        d={STAR_PATH}
        fill={`url(#${prismUlGradId})`}
        clipPath={`url(#${prismClipId})`}
      />
    </svg>
  );
};
