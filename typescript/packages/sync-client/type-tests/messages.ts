import { deSync, syncMessages } from '@baukit/sync-client/messages';

const title: string = deSync['Some entries need an update'];

export { syncMessages, title };
