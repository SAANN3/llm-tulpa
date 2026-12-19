export const offeredLevels = (modes: string[] | null): string[] => modes ?? ['on', 'off']

/** The first of the levels, in the order given, that the model offers; null when it offers none of them */
export const firstOffered = (candidates: Array<string | null | undefined>, modes: string[] | null): string | null => {
    const offered = offeredLevels(modes)
    return candidates.find((level): level is string => level != null && offered.includes(level)) ?? null
};
