import rule from './no-catch-only-expect.js';
import { testRule } from './rule-tester.js';

const inTest = (body) => `test('x', async () => { ${body} });`;

testRule('no-catch-only-expect', rule, {
  valid: [
    inTest('expect(() => run()).toThrow(CodedError);'),
    inTest('try { run(); throw new Error("no error"); } catch (error) { expect(error).toBe(1); }'),
    inTest('try { run(); expect.unreachable(); } catch (error) { expect(error).toBe(1); }'),
    inTest('expect.assertions(1); try { run(); } catch (error) { expect(error).toBe(1); }'),
    inTest('expect(run).toThrow(); try { run(); } catch (error) { expect(error.code).toBe(1); }'),
    inTest('try { expect(run()).toBe(1); } catch (error) { expect(error).toBe(1); }'),
    inTest(
      'let e; try { run(); } catch (error) { e = error; expect(e).toBe(1); } expect(e).toBe(1);',
    ),
    inTest('try { run(); } catch (error) { return error; }'),
  ],
  invalid: [
    [inTest('try { run(); } catch (error) { expect(error).toBe(1); }'), 'passes'],
    [inTest('expect(a).toBe(1); try { await run(); } catch { expect(b).toBe(1); }'), 'passes'],
  ],
});
