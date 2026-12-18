module.exports = {
  preset: 'jest-expo',
  testMatch: ['<rootDir>/src/expo-router.native.test.tsx'],
  transformIgnorePatterns: [],
  moduleNameMapper: {
    '^(\\.{1,2}/.*)\\.js$': '$1',
  },
};
