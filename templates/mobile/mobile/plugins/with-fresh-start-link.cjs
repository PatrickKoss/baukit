const { withMainActivity } = require('expo/config-plugins');

const CREATE = /^( *)super\.onCreate\(.*\)$/mu;
const BUNDLE_IMPORT = /^import android\.os\.Bundle$/mu;
const LAST_BRACE = /\}\s*$/u;
const MARKER = 'dropUsedStartLink';

const METHODS = `
  private fun ${MARKER}(savedInstanceState: Bundle?) {
    val fromHistory = intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0
    if (savedInstanceState != null || fromHistory) intent = Intent(intent).setData(null)
  }

  override fun onNewIntent(intent: Intent) {
    setIntent(intent)
    super.onNewIntent(intent)
  }
}
`;

/** Changes the Kotlin source of the `MainActivity` that `expo prebuild` writes. */
function dropUsedStartLink(source) {
  if (source.includes(MARKER)) return source;
  const isKnown = CREATE.test(source) && BUNDLE_IMPORT.test(source);
  if (!isKnown || source.includes('fun onNewIntent')) {
    throw new Error(
      'with-fresh-start-link.cjs cannot change this MainActivity. Merge the code of the plugin into yours by hand.',
    );
  }
  return source
    .replace(BUNDLE_IMPORT, 'import android.content.Intent\n$&')
    .replace(CREATE, `$1${MARKER}(savedInstanceState)\n$&`)
    .replace(LAST_BRACE, METHODS);
}

/**
 * Android keeps the intent that first started the app. When it creates the activity again after the
 * process ended, `getIntent()` returns that intent, so the app would open a link that was used long
 * ago. A link tapped at such a start comes through `onNewIntent`, before the app asks for its link.
 * https://developer.android.com/reference/android/app/Activity#onNewIntent(android.content.Intent)
 */
module.exports = (config) =>
  withMainActivity(config, (mod) => {
    mod.modResults.contents = dropUsedStartLink(mod.modResults.contents);
    return mod;
  });
module.exports.dropUsedStartLink = dropUsedStartLink;
