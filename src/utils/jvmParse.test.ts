import {describe, expect, it} from "vitest";
import {
  decodeClassName,
  parseHisto,
  parseSysProps,
  parseThreadDump,
  parseVmFlags,
} from "./jvmParse";

const THREAD_DUMP = `2026-12-29 14:00:00
Full thread dump OpenJDK 64-Bit Server VM (17.0.2+8 mixed mode):

"main" #1 prio=5 os_prio=0 cpu=1200ms tid=0x0001 nid=0x02 waiting on condition [0x0000]
   java.lang.Thread.State: TIMED_WAITING (sleeping)
	at java.lang.Thread.sleep(java.base@17.0.2/Native Method)

"http-nio-8080-exec-1" #20 daemon prio=5 os_prio=0 tid=0x0002 nid=0x03 runnable [0x0000]
   java.lang.Thread.State: RUNNABLE
	at sun.nio.ch.Net.poll(java.base@17.0.2/Native Method)

"pool-1-thread-1" #21 prio=5 os_prio=0 tid=0x0003 nid=0x04 waiting on condition [0x0000]
   java.lang.Thread.State: WAITING (parking)
	at jdk.internal.misc.Unsafe.park(java.base@17.0.2/Native Method)

"blocked-worker" #22 prio=5 os_prio=0 tid=0x0004 nid=0x05 blocked [0x0000]
   java.lang.Thread.State: BLOCKED (on object monitor)
	at com.foo.Service.work(Service.java:10)
`;

const HISTO = `
 num     #instances         #bytes  class name (module)
-------------------------------------------------------
   1:         50000        4000000  java.lang.String (java.base)
   2:         30000        2400000  [B (java.base)
   3:         10000         800000  com.foo.Order
   4:          5000         400000  [Ljava.lang.String; (java.base)
Total        195000        9200000
`;

const VM_FLAGS = `12345:
-XX:CICompilerCount=2 -XX:InitialHeapSize=268435456 -XX:MaxHeapSize=4294967296 -XX:MaxMetaspaceSize=536870912 -XX:ReservedCodeCacheSize=251658240 -XX:+UseG1GC -XX:-UseCompressedOops -XX:MaxNewSize=1431306240
`;

const SYS_PROPS = `Java System Properties:

12345:
java.runtime.name = OpenJDK Runtime Environment
java.vm.version = 17.0.2+8
java.home = C:\\jdk-17
os.name = Windows 11
sun.java.command = com.foo.App
`;

describe("parseThreadDump", () => {
  it("统计线程状态 / 守护线程 / 总数", () => {
    const s = parseThreadDump(THREAD_DUMP)!;
    expect(s.total).toBe(4);
    expect(s.daemon).toBe(1);
    expect(s.deadlock).toBe(false);
    const map = Object.fromEntries(s.states.map((x) => [x.state, x.count]));
    expect(map.RUNNABLE).toBe(1);
    expect(map.BLOCKED).toBe(1);
    expect(map.WAITING).toBe(1);
    expect(map.TIMED_WAITING).toBe(1);
  });

  it("识别死锁标记", () => {
    const s = parseThreadDump(THREAD_DUMP + "\nFound one Java-level deadlock:\n")!;
    expect(s.deadlock).toBe(true);
  });

  it("空输出返回 null", () => {
    expect(parseThreadDump("")).toBeNull();
    expect(parseThreadDump("no threads here")).toBeNull();
  });
});

describe("parseHisto", () => {
  it("解析条目与 Total，按字节降序取 Top", () => {
    const s = parseHisto(HISTO)!;
    expect(s.classCount).toBe(4);
    expect(s.totalInstances).toBe(195000);
    expect(s.totalBytes).toBe(9200000);
    expect(s.top[0]!.name).toBe("java.lang.String");
    expect(s.top[1]!.name).toBe("byte[]");
    expect(s.top[3]!.name).toBe("java.lang.String[]");
  });

  it("无 Total 行时用条目合计兜底", () => {
    const s = parseHisto(HISTO.replace(/^Total.*$/m, ""))!;
    expect(s.totalBytes).toBe(7600000);
  });
});

describe("decodeClassName", () => {
  it("解码常见 JVM 内部类型名", () => {
    expect(decodeClassName("[B")).toBe("byte[]");
    expect(decodeClassName("[C")).toBe("char[]");
    expect(decodeClassName("[[I")).toBe("int[][]");
    expect(decodeClassName("[Ljava.lang.String;")).toBe("java.lang.String[]");
    expect(decodeClassName("com.foo.Order")).toBe("com.foo.Order");
  });
});

describe("parseVmFlags", () => {
  it("解析数值 / 布尔 flags 与内存配置", () => {
    const s = parseVmFlags(VM_FLAGS)!;
    expect(s.initialHeap).toBe(268435456);
    expect(s.maxHeap).toBe(4294967296);
    expect(s.maxMetaspace).toBe(536870912);
    expect(s.codeCache).toBe(251658240);
    const g1 = s.flags.find((f) => f.name === "UseG1GC")!;
    expect(g1.kind).toBe("bool");
    expect(g1.value).toBe("true");
    const compressed = s.flags.find((f) => f.name === "UseCompressedOops")!;
    expect(compressed.value).toBe("false");
  });
});

describe("parseSysProps", () => {
  it("解析 key = value 并跳过头部", () => {
    const props = parseSysProps(SYS_PROPS)!;
    const map = Object.fromEntries(props.map((p) => [p.key, p.value]));
    expect(map["java.vm.version"]).toBe("17.0.2+8");
    expect(map["os.name"]).toBe("Windows 11");
    expect(props.some((p) => p.key === "Java System Properties")).toBe(false);
  });
});