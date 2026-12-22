import {describe, expect, it} from "vitest";
import {
  parseEnvVars,
  parseOverrideProperties,
  serializeEnvVars,
  serializeOverrideProperties,
} from "./envVars";

describe("envVars", () => {
  it("parses empty / malformed input leniently", () => {
    expect(parseEnvVars(null)).toEqual([]);
    expect(parseEnvVars("")).toEqual([]);
    expect(parseEnvVars("not-json")).toEqual([]);
  });

  it("roundtrips normal entries and only writes secret when true", () => {
    const parsed = parseEnvVars(
      JSON.stringify([
        {key: "FOO", value: "bar"},
        {key: "TOKEN", value: "s3cret", secret: true},
        {key: "  ", value: "ignored"},
      ])
    );
    expect(parsed).toHaveLength(2);
    expect(parsed[0]).toMatchObject({key: "FOO", value: "bar", secret: false});
    expect(parsed[1]).toMatchObject({key: "TOKEN", value: "s3cret", secret: true});

    const json = serializeEnvVars(parsed);
    expect(json).toBeTruthy();
    const raw = JSON.parse(json!) as Array<Record<string, unknown>>;
    expect(raw[0]).toEqual({key: "FOO", value: "bar"});
    expect(raw[1]).toEqual({key: "TOKEN", value: "s3cret", secret: true});
  });

  it("returns null when there are no non-empty keys", () => {
    expect(serializeEnvVars([])).toBeNull();
    expect(
      serializeEnvVars([{id: "a", key: "  ", value: "x"}])
    ).toBeNull();
  });

  it("preserves undecryptable dpapi ciphertext until user enters a new value", () => {
    const parsed = parseEnvVars(
      JSON.stringify([
        {key: "DB_PASSWORD", value: "dpapi:deadbeef", secret: true},
      ])
    );
    expect(parsed[0]).toMatchObject({
      key: "DB_PASSWORD",
      value: "",
      secret: true,
      encryptedValue: "dpapi:deadbeef",
    });

    // 未修改：原样回写密文，后端看到 dpapi: 前缀跳过二次加密
    const unchanged = JSON.parse(serializeEnvVars(parsed)!) as Array<
      Record<string, unknown>
    >;
    expect(unchanged[0]).toEqual({
      key: "DB_PASSWORD",
      value: "dpapi:deadbeef",
      secret: true,
    });

    // 用户输入新值：用新明文替换，不再回写旧密文
    const edited = parsed.map((e) =>
      e.value === "" ? {...e, value: "new-secret"} : e
    );
    const rewritten = JSON.parse(serializeEnvVars(edited)!) as Array<
      Record<string, unknown>
    >;
    expect(rewritten[0]).toEqual({
      key: "DB_PASSWORD",
      value: "new-secret",
      secret: true,
    });
  });

  it("roundtrips override properties", () => {
    const parsed = parseOverrideProperties(
      JSON.stringify([
        {key: "server.port", value: "8080"},
        {key: "", value: "ignored"},
      ])
    );
    expect(parsed).toHaveLength(1);
    expect(parsed[0]).toMatchObject({key: "server.port", value: "8080"});
    expect(serializeOverrideProperties(parsed)).toBe(
      JSON.stringify([{key: "server.port", value: "8080"}])
    );
    expect(parseOverrideProperties("bad")).toEqual([]);
    expect(serializeOverrideProperties([])).toBeNull();
  });
});
