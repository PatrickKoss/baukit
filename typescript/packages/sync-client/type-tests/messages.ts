import { deSync, refusedRowTexts, syncMessages } from '@baukit/sync-client/messages';

const title: string = deSync['Some entries need an update'];
const texts = refusedRowTexts({ count: 1, needsUpdate: 0, waiting: 1, byType: [] });
const waiting: string | undefined = texts && deSync[texts.title];

export { syncMessages, title, waiting };
