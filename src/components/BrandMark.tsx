import React from "react";

interface BrandMarkProps {
  className?: string;
}

/**
 * Pure geometric AgentDesk emblem (>_) — strictly original, zero third-party branding.
 */
export const BrandMark: React.FC<BrandMarkProps> = ({ className = "h-6 w-6" }) => {
  return (
    <svg
      viewBox="0 0 32 32"
      fill="none"
      xmlns="http://www.w3.org/2000/svg"
      className={className}
      aria-hidden="true"
    >
      <rect
        x="2"
        y="2"
        width="28"
        height="28"
        rx="8"
        className="fill-indigo-600/25 stroke-indigo-400/70"
        strokeWidth="1.75"
      />
      <path
        d="M9.5 11.5L14.5 16L9.5 20.5"
        className="stroke-indigo-300"
        strokeWidth="2.2"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        d="M16.5 20.5H22.5"
        className="stroke-emerald-300"
        strokeWidth="2.2"
        strokeLinecap="round"
      />
    </svg>
  );
};
