import assert from "node:assert/strict";
import { test } from "node:test";
import { hashes } from "./embed.ts";

void test("only the scripts of the page may run", () => {
  const [first, second, ...rest] = hashes("<script type=\"module\">alert(1)</script><p><script>let a = '<script>';\r\n</script>").split(
    " ",
  );
  // Of `printf 'alert(1)' | openssl dgst -sha256 -binary | base64`, and of the other with "\n" at its end.
  assert.equal(first, "'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI='");
  assert.equal(second, "'sha256-p+OCyhoDrbO9FuFF7eT9K42+lOgqK52GzcTu5J9+8V0='");
  assert.deepEqual(rest, []);
});
