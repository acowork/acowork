/**
 * Shell icon — lucide `SquareTerminal` with its top edge drawn heavy, so the
 * frame reads as a terminal window's title bar rather than a plain square.
 *
 * Shared by the two ADR-130 shell entries (node banner in the sidebar, and the
 * workspace panel's own toolbar) so the two glyphs cannot drift apart.
 */
export function ShellIcon({ className }: { className?: string }) {
    return (
        <svg
            className={className}
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth={2}
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
        >
            <rect width="18" height="18" x="3" y="3" rx="2" />
            <path d="m7 11 2-2-2-2" />
            <path d="M11 13h4" />
            {/* Title bar. */}
            <path d="M5 3h14" strokeWidth={3.5} />
        </svg>
    );
}
