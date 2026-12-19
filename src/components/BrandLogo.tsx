import React from "react";

interface BrandLogoProps {
  className?: string;
}

export const BrandLogo: React.FC<BrandLogoProps> = ({ className = "h-7 w-7" }) => {
  return (
    <svg
      viewBox="0 0 64 64"
      fill="none"
      xmlns="http://www.w3.org/2000/svg"
      className={className}
      aria-hidden="true"
    >
      <defs>
        <linearGradient id="snaplex-bg" x1="4" y1="4" x2="60" y2="60" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#0C1324" />
          <stop offset="55%" stopColor="#162952" />
          <stop offset="100%" stopColor="#0F172A" />
        </linearGradient>
        <linearGradient id="snaplex-bracket" x1="12" y1="52" x2="52" y2="12" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#0EA5E9" />
          <stop offset="100%" stopColor="#7DD3FC" />
        </linearGradient>
        <radialGradient id="snaplex-glow" cx="32" cy="32" r="18" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#38BDF8" stopOpacity="0.45" />
          <stop offset="100%" stopColor="#38BDF8" stopOpacity="0" />
        </radialGradient>
      </defs>
      <rect
        x="3"
        y="3"
        width="58"
        height="58"
        rx="14"
        fill="url(#snaplex-bg)"
        stroke="#38BDF8"
        strokeOpacity="0.35"
        strokeWidth="1.5"
      />
      <circle cx="32" cy="32" r="18" fill="url(#snaplex-glow)" />
      {/* Four viewfinder corner brackets */}
      <path
        d="M14 23V16C14 14.8954 14.8954 14 16 14H23"
        stroke="url(#snaplex-bracket)"
        strokeWidth="4.2"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        d="M41 14H48C49.1046 14 50 14.8954 50 16V23"
        stroke="url(#snaplex-bracket)"
        strokeWidth="4.2"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        d="M14 41V48C14 49.1046 14.8954 50 16 50H23"
        stroke="url(#snaplex-bracket)"
        strokeWidth="4.2"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        d="M50 41V48C50 49.1046 49.1046 50 48 50H41"
        stroke="url(#snaplex-bracket)"
        strokeWidth="4.2"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      {/* Center 4-point AI prism star */}
      <path
        d="M32 18.5C33.4 26.8 37.2 30.6 45.5 32C37.2 33.4 33.4 37.2 32 45.5C30.6 37.2 26.8 33.4 18.5 32C26.8 30.6 30.6 26.8 32 18.5Z"
        fill="#FFFFFF"
      />
    </svg>
  );
};
