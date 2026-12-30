/**
 * The group's routing prompt bounds (ADR-137 D3), mirrored from the server
 * constant `acowork_core::intent::chat_kinds::ROUTE_PROMPT_MAX_CHARS`. The
 * textarea uses it for its live counter and its save gate; the store refuses
 * a longer write with `route_prompt_too_long` either way.
 */
export const ROUTE_PROMPT_MAX_CHARS = 2000;
