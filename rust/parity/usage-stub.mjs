// Replaces `@/lib/usageDb.js` while the parity tools run: calls are noted
// instead of written to a database. Like the real one, it keeps the object and
// writes it out later.
globalThis.__usage = [];
const note = (kind) => (...a) => { globalThis.__usage.push([kind, a]); return Promise.resolve(); };
export const trackPendingRequest = note("pending"), appendRequestLog = note("request-log"), saveRequestDetail = note("detail"), saveRequestUsage = note("usage");
