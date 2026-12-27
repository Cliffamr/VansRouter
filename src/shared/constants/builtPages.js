// Pages of names that only the user's database knows cannot be built ahead of
// time one by one. One page is built with this in place of the name, and the
// gateway (rust/) puts the real name there. Next itself never needs it.
export const ANY_NAME = "__any__";
