// 纯函数断言：词级 diff 的 LCS 表不因新旧行 token 数不对称而越界。
// 跑法：node --experimental-strip-types scripts/diff.test.ts（需 Node ≥ 22.6）
import assert from "node:assert/strict";
import { wordDiff } from "../src/lib/diff/wordDiff.ts";

// 回归：新行 token 远多于旧行且无公共 token 时，spans(b, a) 曾索引到
// dp[n + 1]（undefined）抛 TypeError。
{
  const r = wordDiff("}", "</script>");
  assert.ok(r, "should produce spans");
  assert.equal(r[0][0].changed, true);
  assert.equal(r[0][0].text, "}");
  assert.equal(r[1][0].text, "</script>");
  assert.equal(r[1][0].changed, true);
}
{
  const r = wordDiff("<script>", "const tagsViewStore = useTagsViewStore();");
  assert.ok(r);
  assert.equal(r[0].map((s) => s.text).join(""), "<script>");
  assert.equal(
    r[1].map((s) => s.text).join(""),
    "const tagsViewStore = useTagsViewStore();",
  );
}

// 有公共片段时前后缀应保持 changed=false。
{
  const r = wordDiff("<template>", '<script setup lang="ts">');
  assert.ok(r);
  assert.deepEqual(r[0], [
    { text: "<", changed: false },
    { text: "template", changed: true },
    { text: ">", changed: false },
  ]);
  assert.deepEqual(r[1], [
    { text: "<", changed: false },
    { text: 'script setup lang="ts"', changed: true },
    { text: ">", changed: false },
  ]);
}

// 两侧文本拼接不丢字。
{
  const pairs: [string, string][] = [
    ["export default {", "const tagsViewStore = useTagsViewStore();"],
    ["a b c", "a x c"],
    ["\t\tconst a = 1;", "\t\tconst b = 2;"],
  ];
  for (const [a, b] of pairs) {
    const r = wordDiff(a, b);
    assert.ok(r);
    assert.equal(r[0].map((s) => s.text).join(""), a);
    assert.equal(r[1].map((s) => s.text).join(""), b);
  }
}

// 超长行（> MAX_TOKENS）返回 null，不尝试 LCS。
assert.equal(wordDiff("a ".repeat(400), "b ".repeat(400)), null);
// 完全相同返回 null。
assert.equal(wordDiff("same", "same"), null);

console.log("diff.test.ts: all assertions passed");
