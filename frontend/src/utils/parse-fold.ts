/** The summary point, as the Behaviour tab edits it. A percentage is 10 to 95; a token count is 1,024 to 2,000,000. */
export const parseFold = (mode: 'fraction' | 'tokens', percentText: string, tokensText: string): { valid: boolean; fraction: number; tokens: number } => {
    const percent = Number(percentText)
    const tokens = Number(tokensText)
    const percentOk = Number.isInteger(percent) && percent >= 10 && percent <= 95
    const tokensOk = Number.isInteger(tokens) && tokens >= 1024 && tokens <= 2_000_000
    return {
        valid: mode === 'fraction' ? percentOk : tokensOk,
        fraction: percent / 100,
        tokens,
    }
}

/** Where a chat of this window is summarized, in tokens. A fixed count is measured back from the end of the window. */
export const foldAtTokens = (mode: 'fraction' | 'tokens', fraction: number, tokens: number, contextMax: number): number => {
    const raw = mode === 'tokens' ? contextMax - tokens : Math.floor(contextMax * fraction)
    return Math.min(contextMax, Math.max(1, raw))
}
