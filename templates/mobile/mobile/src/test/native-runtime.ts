// React Native has no BroadcastChannel. Node's is ref'd once it has a listener, and
// @clerk/clerk-js opens one at import, so an in-band Jest run would never exit.
Reflect.deleteProperty(globalThis, 'BroadcastChannel');
// React Native has no global `crypto` either. Code that needs it must fail here as on a device.
Reflect.deleteProperty(globalThis, 'crypto');
