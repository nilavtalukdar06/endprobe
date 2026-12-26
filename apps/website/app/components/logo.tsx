import { Link } from "react-router";
import { site } from "~/lib/site";
import { cn } from "~/lib/utils";

// An "E" whose middle bar is a probe, reaching for an endpoint.
// Blocks on an 8 by 8 grid: x, y, width, height. Also in public/favicon.svg.
export const markBlocks = [
  [0, 0, 2, 8],
  [2, 0, 6, 2],
  [2, 3, 3, 2],
  [6, 3, 2, 2],
  [2, 6, 6, 2],
];

const path = markBlocks
  .map(([x, y, width, height]) => `M${x} ${y}h${width}v${height}h-${width}z`)
  .join("");

export function LogoMark({ className }: { className?: string }) {
  return (
    <svg
      viewBox="0 0 8 8"
      fill="currentColor"
      shapeRendering="crispEdges"
      aria-hidden="true"
      className={className}
    >
      <path d={path} />
    </svg>
  );
}

export function Logo({ className }: { className?: string }) {
  return (
    <Link
      to="/"
      aria-label={`${site.name} home`}
      className={cn("flex items-center gap-2", className)}
    >
      <LogoMark className="size-4" />
      <span className="text-[17px] leading-none font-normal tracking-[-0.02em]">
        {site.name}
      </span>
    </Link>
  );
}
