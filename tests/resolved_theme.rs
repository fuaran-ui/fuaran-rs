//! Oracle parity, §21.1 bounds, top-down surface propagation, and 5-layer
//! runtime state resolution tests for `ResolvedTheme`.

use fuaran_rs::limits::{MAX_ARRAY_LENGTH, MAX_DOCUMENT_BYTES, MAX_JSON_DEPTH, MAX_STRING_LENGTH};
use fuaran_rs::theme::{
    AvailabilityState, ConcreteAppearance, ConcreteSurface, FocusState, PointerState,
    ResolvedPaint, ResolvedTheme, Rgba8, RuntimeState, SelectionState, SurfacePolarity, ThemeMode,
    ValidationState,
};
use fuaran_rs::wire::{
    Appearance, BoxRole, DecodeErrorCode, SurfaceRole, ToneVariant, decode_node,
};

#[rustfmt::skip]
const REFERENCE_THEME_JSON: &str = r####"{"$type":"ResolvedTheme","appearanceRules":[{"appearance":"Solid","nodeKind":"button","tone":"Brand"},{"appearance":"Solid","nodeKind":"button","tone":"Critical"},{"appearance":"Outline","nodeKind":"button"},{"appearance":"Subtle","nodeKind":"badge"},{"appearance":"Subtle","nodeKind":"callout"},{"appearance":"Subtle","nodeKind":"toast"},{"appearance":"Outline","boxRole":"Section","nodeKind":"box"},{"appearance":"Plain","nodeKind":"link"}],"boxSurfaceRules":[{"boxRole":"Main","surface":"Canvas"},{"boxRole":"Section","surface":"Region"},{"boxRole":"Navigation","surface":"Region"},{"boxRole":"Header","surface":"Region"}],"breakpoints":{"lg":"1024px","md":"768px","sm":"640px"},"buttonFontSize":"var(--fuaran-text-base, 14px)","chromaticDistribution":"Balanced","componentOverrides":[],"dark":{"canvas":{"accent":{"fg":"#ba92ff","graphical":"#a178e5","onSolid":"#ffffff","outlineBorder":"#a178e5","solidBg":"#7d54bd","subtleBg":"#211a2e"},"baselines":{"controlBorder":"#6a737e","decorativeRule":"#242a31","focusRingColor":"#80a9ff","mutedInk":"#9399a0","primaryInk":"#e9eff7","secondaryInk":"#b8bec7","selectionBg":"#121d37","selectionIndicator":"#94b6ff","selectionInk":"#94b6ff","surfaceBg":"#0c1015"},"polarity":"DarkSurface","states":{"brand":{"activeFg":"#b8cfff","activeSolidBg":"#2253de","activeSubtleBg":"#212f4f","disabledBg":"#171a1d","disabledBorder":"#242a31","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#a7c4ff","hoverSolidBg":"#2b5fea","hoverSubtleBg":"#1a2744"},"critical":{"activeFg":"#ffb9af","activeSolidBg":"#b91b1c","activeSubtleBg":"#482622","disabledBg":"#171a1d","disabledBorder":"#242a31","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#ffa79c","hoverSolidBg":"#c62c27","hoverSubtleBg":"#3d1e1a"},"default":{"activeFg":"#ffffff","activeSolidBg":"#ffffff","activeSubtleBg":"#1c2127","disabledBg":"#171a1d","disabledBorder":"#242a31","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#fafcff","hoverSolidBg":"#fafcff","hoverSubtleBg":"#14191f"},"info":{"activeFg":"#c7d9ff","activeSolidBg":"#5a89ff","activeSubtleBg":"#24304a","disabledBg":"#171a1d","disabledBorder":"#242a31","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#b6cdff","hoverSolidBg":"#4f7df6","hoverSubtleBg":"#1c283f"},"subdued":{"activeFg":"#d0d6e0","activeSolidBg":"#d0d6e0","activeSubtleBg":"#2b3139","disabledBg":"#171a1d","disabledBorder":"#242a31","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#c4cbd4","hoverSolidBg":"#c5cbd4","hoverSubtleBg":"#23292f"},"success":{"activeFg":"#7ee4bb","activeSolidBg":"#3fa680","activeSubtleBg":"#22352d","disabledBg":"#171a1d","disabledBorder":"#242a31","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#75d8b1","hoverSolidBg":"#349b76","hoverSubtleBg":"#1a2c24"},"warning":{"activeFg":"#ffb187","activeSolidBg":"#9f4700","activeSubtleBg":"#422a1e","disabledBg":"#171a1d","disabledBorder":"#242a31","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#ff9f6b","hoverSolidBg":"#ae4f00","hoverSubtleBg":"#372217"}},"tones":{"brand":{"fg":"#94b6ff","onSolid":"#ffffff","outlineBorder":"#476dc4","solidBg":"#366cf8","subtleBg":"#121d37","subtleBorder":"#244084"},"critical":{"fg":"#ff9285","onSolid":"#ffffff","outlineBorder":"#af5148","solidBg":"#d43b34","subtleBg":"#311512","subtleBorder":"#732a24"},"default":{"fg":"#e9eff7","onSolid":"#030305","outlineBorder":"#6a737e","solidBg":"#e9eff7","subtleBg":"#0c1015","subtleBorder":"#242a31"},"info":{"fg":"#a3c0ff","onSolid":"#030305","outlineBorder":"#516fb6","solidBg":"#4671e4","subtleBg":"#141e33","subtleBorder":"#2b427a"},"subdued":{"fg":"#b8bec7","onSolid":"#030305","outlineBorder":"#6a737e","solidBg":"#b8bec7","subtleBg":"#1a1f25","subtleBorder":"#6a737e"},"success":{"fg":"#6dcaa5","onSolid":"#020403","outlineBorder":"#497f68","solidBg":"#2b8e6b","subtleBg":"#12221b","subtleBorder":"#234f3e"},"warning":{"fg":"#f78f54","onSolid":"#ffffff","outlineBorder":"#9e603e","solidBg":"#bc5b18","subtleBg":"#2c190f","subtleBorder":"#67371b"}}},"chrome":{"accent":{"fg":"#ba92ff","graphical":"#a178e5","onSolid":"#ffffff","outlineBorder":"#a178e5","solidBg":"#7d54bd","subtleBg":"#261f33"},"baselines":{"controlBorder":"#707887","decorativeRule":"#2a2e36","focusRingColor":"#80a9ff","mutedInk":"#9498a0","primaryInk":"#eaeff7","secondaryInk":"#b9bec7","selectionBg":"#16223c","selectionIndicator":"#94b6ff","selectionInk":"#94b6ff","surfaceBg":"#10141c"},"polarity":"DarkSurface","states":{"brand":{"activeFg":"#b8cfff","activeSolidBg":"#2253de","activeSubtleBg":"#263554","disabledBg":"#1c1e22","disabledBorder":"#2a2e36","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#a7c4ff","hoverSolidBg":"#2b5fea","hoverSubtleBg":"#1e2c49"},"critical":{"activeFg":"#ffb9af","activeSolidBg":"#b91b1c","activeSubtleBg":"#4d2b27","disabledBg":"#1c1e22","disabledBorder":"#2a2e36","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#ffa79c","hoverSolidBg":"#c62c27","hoverSubtleBg":"#42231f"},"default":{"activeFg":"#ffffff","activeSolidBg":"#ffffff","activeSubtleBg":"#20252f","disabledBg":"#1c1e22","disabledBorder":"#2a2e36","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#fafcff","hoverSolidBg":"#fafcff","hoverSubtleBg":"#191d26"},"info":{"activeFg":"#c7d9ff","activeSolidBg":"#5a89ff","activeSubtleBg":"#29354f","disabledBg":"#1c1e22","disabledBorder":"#2a2e36","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#b6cdff","hoverSolidBg":"#4f7df6","hoverSubtleBg":"#222c44"},"subdued":{"activeFg":"#d1d6e0","activeSolidBg":"#d1d6e0","activeSubtleBg":"#32363e","disabledBg":"#1c1e22","disabledBorder":"#2a2e36","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#c6cbd4","hoverSolidBg":"#c6cbd4","hoverSubtleBg":"#292d35"},"success":{"activeFg":"#7ee4bb","activeSolidBg":"#3fa680","activeSubtleBg":"#273b32","disabledBg":"#1c1e22","disabledBorder":"#2a2e36","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#75d8b1","hoverSolidBg":"#349b76","hoverSubtleBg":"#1f3129"},"warning":{"activeFg":"#ffb187","activeSolidBg":"#9f4700","activeSubtleBg":"#473023","disabledBg":"#1c1e22","disabledBorder":"#2a2e36","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#ff9f6b","hoverSolidBg":"#ae4f00","hoverSubtleBg":"#3d271c"}},"tones":{"brand":{"fg":"#94b6ff","onSolid":"#ffffff","outlineBorder":"#4d73ca","solidBg":"#366cf8","subtleBg":"#16223c","subtleBorder":"#29468b"},"critical":{"fg":"#ff9285","onSolid":"#ffffff","outlineBorder":"#b5574e","solidBg":"#d43b34","subtleBg":"#361a17","subtleBorder":"#793029"},"default":{"fg":"#eaeff7","onSolid":"#030305","outlineBorder":"#707887","solidBg":"#eaeff7","subtleBg":"#10141c","subtleBorder":"#2a2e36"},"info":{"fg":"#a3c0ff","onSolid":"#030305","outlineBorder":"#5675bd","solidBg":"#4671e4","subtleBg":"#192238","subtleBorder":"#304780"},"subdued":{"fg":"#b9bec7","onSolid":"#030305","outlineBorder":"#707887","solidBg":"#b9bec7","subtleBg":"#20232a","subtleBorder":"#707887"},"success":{"fg":"#6dcaa5","onSolid":"#020403","outlineBorder":"#4e856e","solidBg":"#2b8e6b","subtleBg":"#172720","subtleBorder":"#295543"},"warning":{"fg":"#f78f54","onSolid":"#ffffff","outlineBorder":"#a56643","solidBg":"#bc5b18","subtleBg":"#311e14","subtleBorder":"#6d3c20"}}},"overlay":{"accent":{"fg":"#ba92ff","graphical":"#a178e5","onSolid":"#ffffff","outlineBorder":"#a178e5","solidBg":"#7d54bd","subtleBg":"#2f283d"},"baselines":{"controlBorder":"#7a8491","decorativeRule":"#333840","focusRingColor":"#80a9ff","mutedInk":"#9499a0","primaryInk":"#e9eff7","secondaryInk":"#b8bec7","selectionBg":"#1f2c46","selectionIndicator":"#94b6ff","selectionInk":"#94b6ff","surfaceBg":"#181d24"},"polarity":"DarkSurface","states":{"brand":{"activeFg":"#b8cfff","activeSolidBg":"#2253de","activeSubtleBg":"#2f3f5f","disabledBg":"#25282b","disabledBorder":"#333840","disabledFg":"#9499a0","focusBorder":"#80a9ff","hoverFg":"#a7c4ff","hoverSolidBg":"#2b5fea","hoverSubtleBg":"#283653"},"critical":{"activeFg":"#ffb9af","activeSolidBg":"#b91b1c","activeSubtleBg":"#58342f","disabledBg":"#25282b","disabledBorder":"#333840","disabledFg":"#9499a0","focusBorder":"#80a9ff","hoverFg":"#ffa79c","hoverSolidBg":"#c62c27","hoverSubtleBg":"#4c2c28"},"default":{"activeFg":"#ffffff","activeSolidBg":"#ffffff","activeSubtleBg":"#292f38","disabledBg":"#25282b","disabledBorder":"#333840","disabledFg":"#9499a0","focusBorder":"#80a9ff","hoverFg":"#fafcff","hoverSolidBg":"#fafcff","hoverSubtleBg":"#21272e"},"info":{"activeFg":"#c7d9ff","activeSolidBg":"#5a89ff","activeSubtleBg":"#333f5a","disabledBg":"#25282b","disabledBorder":"#333840","disabledFg":"#9499a0","focusBorder":"#80a9ff","hoverFg":"#b6cdff","hoverSolidBg":"#4f7df6","hoverSubtleBg":"#2b364f"},"subdued":{"activeFg":"#d0d6e0","activeSolidBg":"#d0d6e0","activeSubtleBg":"#3a4048","disabledBg":"#25282b","disabledBorder":"#333840","disabledFg":"#9499a0","focusBorder":"#80a9ff","hoverFg":"#c4cbd4","hoverSolidBg":"#c5cbd4","hoverSubtleBg":"#32373e"},"success":{"activeFg":"#7ee4bb","activeSolidBg":"#3fa680","activeSubtleBg":"#31443b","disabledBg":"#25282b","disabledBorder":"#333840","disabledFg":"#9499a0","focusBorder":"#80a9ff","hoverFg":"#75d8b1","hoverSolidBg":"#349b76","hoverSubtleBg":"#293b33"},"warning":{"activeFg":"#ffb187","activeSolidBg":"#9f4700","activeSubtleBg":"#51392d","disabledBg":"#25282b","disabledBorder":"#333840","disabledFg":"#9499a0","focusBorder":"#80a9ff","hoverFg":"#ff9f6b","hoverSolidBg":"#ae4f00","hoverSubtleBg":"#473125"}},"tones":{"brand":{"fg":"#94b6ff","onSolid":"#ffffff","outlineBorder":"#577fd7","solidBg":"#366cf8","subtleBg":"#1f2c46","subtleBorder":"#335197"},"critical":{"fg":"#ff9285","onSolid":"#ffffff","outlineBorder":"#c26359","solidBg":"#d43b34","subtleBg":"#40231f","subtleBorder":"#853a33"},"default":{"fg":"#e9eff7","onSolid":"#030305","outlineBorder":"#7a8491","solidBg":"#e9eff7","subtleBg":"#181d24","subtleBorder":"#333840"},"info":{"fg":"#a3c0ff","onSolid":"#030305","outlineBorder":"#6180c9","solidBg":"#4671e4","subtleBg":"#222c42","subtleBorder":"#3a528c"},"subdued":{"fg":"#b8bec7","onSolid":"#030305","outlineBorder":"#7a8491","solidBg":"#b8bec7","subtleBg":"#282d33","subtleBorder":"#7a8491"},"success":{"fg":"#6dcaa5","onSolid":"#020403","outlineBorder":"#5a9079","solidBg":"#2b8e6b","subtleBg":"#203029","subtleBorder":"#335f4d"},"warning":{"fg":"#f78f54","onSolid":"#ffffff","outlineBorder":"#b1714e","solidBg":"#bc5b18","subtleBg":"#3b271d","subtleBorder":"#78462a"}}},"region":{"accent":{"fg":"#ba92ff","graphical":"#a178e5","onSolid":"#ffffff","outlineBorder":"#a178e5","solidBg":"#7d54bd","subtleBg":"#2b2438"},"baselines":{"controlBorder":"#757f8b","decorativeRule":"#2e343b","focusRingColor":"#80a9ff","mutedInk":"#9399a0","primaryInk":"#e9eff7","secondaryInk":"#b8bec7","selectionBg":"#1b2742","selectionIndicator":"#94b6ff","selectionInk":"#94b6ff","surfaceBg":"#14191f"},"polarity":"DarkSurface","states":{"brand":{"activeFg":"#b8cfff","activeSolidBg":"#2253de","activeSubtleBg":"#2b3a5b","disabledBg":"#202327","disabledBorder":"#2e343b","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#a7c4ff","hoverSolidBg":"#2b5fea","hoverSubtleBg":"#23314f"},"critical":{"activeFg":"#ffb9af","activeSolidBg":"#b91b1c","activeSubtleBg":"#52302b","disabledBg":"#202327","disabledBorder":"#2e343b","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#ffa79c","hoverSolidBg":"#c62c27","hoverSubtleBg":"#472823"},"default":{"activeFg":"#ffffff","activeSolidBg":"#ffffff","activeSubtleBg":"#252b32","disabledBg":"#202327","disabledBorder":"#2e343b","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#fafcff","hoverSolidBg":"#fafcff","hoverSubtleBg":"#1d2229"},"info":{"activeFg":"#c7d9ff","activeSolidBg":"#5a89ff","activeSubtleBg":"#2f3a55","disabledBg":"#202327","disabledBorder":"#2e343b","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#b6cdff","hoverSolidBg":"#4f7df6","hoverSubtleBg":"#273149"},"subdued":{"activeFg":"#d0d6e0","activeSolidBg":"#d0d6e0","activeSubtleBg":"#353b44","disabledBg":"#202327","disabledBorder":"#2e343b","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#c4cbd4","hoverSolidBg":"#c5cbd4","hoverSubtleBg":"#2c323a"},"success":{"activeFg":"#7ee4bb","activeSolidBg":"#3fa680","activeSubtleBg":"#2c4037","disabledBg":"#202327","disabledBorder":"#2e343b","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#75d8b1","hoverSolidBg":"#349b76","hoverSubtleBg":"#25362f"},"warning":{"activeFg":"#ffb187","activeSolidBg":"#9f4700","activeSubtleBg":"#4c3528","disabledBg":"#202327","disabledBorder":"#2e343b","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#ff9f6b","hoverSolidBg":"#ae4f00","hoverSubtleBg":"#422c20"}},"tones":{"brand":{"fg":"#94b6ff","onSolid":"#ffffff","outlineBorder":"#5279d1","solidBg":"#366cf8","subtleBg":"#1b2742","subtleBorder":"#2e4c91"},"critical":{"fg":"#ff9285","onSolid":"#ffffff","outlineBorder":"#bc5d53","solidBg":"#d43b34","subtleBg":"#3b1f1b","subtleBorder":"#80352f"},"default":{"fg":"#e9eff7","onSolid":"#030305","outlineBorder":"#757f8b","solidBg":"#e9eff7","subtleBg":"#14191f","subtleBorder":"#2e343b"},"info":{"fg":"#a3c0ff","onSolid":"#030305","outlineBorder":"#5c7bc3","solidBg":"#4671e4","subtleBg":"#1e273d","subtleBorder":"#364d86"},"subdued":{"fg":"#b8bec7","onSolid":"#030305","outlineBorder":"#757f8b","solidBg":"#b8bec7","subtleBg":"#23282f","subtleBorder":"#757f8b"},"success":{"fg":"#6dcaa5","onSolid":"#020403","outlineBorder":"#548b74","solidBg":"#2b8e6b","subtleBg":"#1c2c25","subtleBorder":"#2e5a48"},"warning":{"fg":"#f78f54","onSolid":"#ffffff","outlineBorder":"#ab6c49","solidBg":"#bc5b18","subtleBg":"#362318","subtleBorder":"#734226"}}},"sunken":{"accent":{"fg":"#ba92ff","graphical":"#a178e5","onSolid":"#ffffff","outlineBorder":"#a178e5","solidBg":"#7d54bd","subtleBg":"#1a1326"},"baselines":{"controlBorder":"#636973","decorativeRule":"#1e2228","focusRingColor":"#80a9ff","mutedInk":"#9498a0","primaryInk":"#eaeff7","secondaryInk":"#b9bec7","selectionBg":"#0b162e","selectionIndicator":"#94b6ff","selectionInk":"#94b6ff","surfaceBg":"#07090d"},"polarity":"DarkSurface","states":{"brand":{"activeFg":"#b8cfff","activeSolidBg":"#2253de","activeSubtleBg":"#1a2845","disabledBg":"#111316","disabledBorder":"#1e2228","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#a7c4ff","hoverSolidBg":"#2b5fea","hoverSubtleBg":"#131f3a"},"critical":{"activeFg":"#ffb9af","activeSolidBg":"#b91b1c","activeSubtleBg":"#3e1e1a","disabledBg":"#111316","disabledBorder":"#1e2228","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#ffa79c","hoverSolidBg":"#c62c27","hoverSubtleBg":"#341613"},"default":{"activeFg":"#ffffff","activeSolidBg":"#ffffff","activeSubtleBg":"#16191f","disabledBg":"#111316","disabledBorder":"#1e2228","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#fafcff","hoverSolidBg":"#fafcff","hoverSubtleBg":"#0f1116"},"info":{"activeFg":"#c7d9ff","activeSolidBg":"#5a89ff","activeSubtleBg":"#1c2842","disabledBg":"#111316","disabledBorder":"#1e2228","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#b6cdff","hoverSolidBg":"#4f7df6","hoverSubtleBg":"#151f37"},"subdued":{"activeFg":"#d1d6e0","activeSolidBg":"#d1d6e0","activeSubtleBg":"#252930","disabledBg":"#111316","disabledBorder":"#1e2228","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#c6cbd4","hoverSolidBg":"#c6cbd4","hoverSubtleBg":"#1d2027"},"success":{"activeFg":"#7ee4bb","activeSolidBg":"#3fa680","activeSubtleBg":"#1a2e25","disabledBg":"#111316","disabledBorder":"#1e2228","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#75d8b1","hoverSolidBg":"#349b76","hoverSubtleBg":"#13251d"},"warning":{"activeFg":"#ffb187","activeSolidBg":"#9f4700","activeSubtleBg":"#392316","disabledBg":"#111316","disabledBorder":"#1e2228","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#ff9f6b","hoverSolidBg":"#ae4f00","hoverSubtleBg":"#2f1b10"}},"tones":{"brand":{"fg":"#94b6ff","onSolid":"#ffffff","outlineBorder":"#3f64b9","solidBg":"#366cf8","subtleBg":"#0b162e","subtleBorder":"#1c377b"},"critical":{"fg":"#ff9285","onSolid":"#ffffff","outlineBorder":"#a4483f","solidBg":"#d43b34","subtleBg":"#280e0b","subtleBorder":"#69211c"},"default":{"fg":"#eaeff7","onSolid":"#030305","outlineBorder":"#636973","solidBg":"#eaeff7","subtleBg":"#07090d","subtleBorder":"#1e2228"},"info":{"fg":"#a3c0ff","onSolid":"#030305","outlineBorder":"#4865ac","solidBg":"#4671e4","subtleBg":"#0d162b","subtleBorder":"#233971"},"subdued":{"fg":"#b9bec7","onSolid":"#030305","outlineBorder":"#636973","solidBg":"#b9bec7","subtleBg":"#14171d","subtleBorder":"#636973"},"success":{"fg":"#6dcaa5","onSolid":"#020403","outlineBorder":"#3f755f","solidBg":"#2b8e6b","subtleBg":"#0b1b14","subtleBorder":"#1a4636"},"warning":{"fg":"#f78f54","onSolid":"#ffffff","outlineBorder":"#945734","solidBg":"#bc5b18","subtleBg":"#241208","subtleBorder":"#5e2e11"}}}},"darkCodeSyntax":{"bg":"#0b0e15","comment":"#999fa9","fg":"#dadee6","keyword":"#9dbdff","number":"#fc9d91","punctuation":"#bca8e3","string":"#e7cc76","type":"#7ddeb6"},"defaultAppearance":"Plain","designLanguageId":"fuaran-reference","designLanguageVersion":"1.0.0","divergingRampHex":["#2686cb","#92badd","#f0eeea","#dfa69c","#c45c51"],"focusRingStyle":"solid","invariants":[{"kind":"ContrastFloor","minRatio":4.5,"role":"body-text"},{"kind":"ChartSeriesDistinct"},{"easing":"ease-out","kind":"MotionVoice","maxDurationMs":200,"weight":0.5},{"includeCvd":true,"kind":"PerceptualSeparation","minDeltaE":18,"roleA":"tone.brand","roleB":"tone.critical"},{"kind":"LightnessEnvelope","max":1,"min":0.94,"token":"surface-bg"},{"kind":"ChromaEnvelope","max":0.03,"token":"surface-bg"},{"kind":"RampValid","labelToken":"chart.ramp.label-ink","rampToken":"sequential"},{"kind":"RampValid","labelToken":"chart.ramp.label-ink","rampKind":"Diverging","rampToken":"diverging"}],"legacyActiveBorders":{"brand":"#3b82f6","critical":"#ef4444","default":"#9ca3af","info":"#3b82f6","subdued":"#6b7280","success":"#10b981","warning":"#f59e0b"},"legacyHoverBorders":{"brand":"#60a5fa","critical":"#f87171","default":"#d1d5db","info":"#60a5fa","subdued":"#9ca3af","success":"#34d399","warning":"#fbbf24"},"light":{"canvas":{"accent":{"fg":"#6c41a9","graphical":"#835ac3","onSolid":"#ffffff","outlineBorder":"#835ac3","solidBg":"#7d54bd","subtleBg":"#f7f4ff"},"baselines":{"controlBorder":"#d1d5db","decorativeRule":"#e5e7eb","focusRingColor":"#93c5fd","mutedInk":"#6b7280","primaryInk":"#1f2937","secondaryInk":"#6b7280","selectionBg":"#eff6ff","selectionIndicator":"#1d4ed8","selectionInk":"#1d4ed8","surfaceBg":"#ffffff"},"polarity":"LightSurface","states":{"brand":{"activeFg":"#1e3a8a","activeSolidBg":"#0731c7","activeSubtleBg":"#bfdbfe","disabledBg":"#f3f4f6","disabledBorder":"#d1d5db","disabledFg":"#6b7280","focusBorder":"#93c5fd","hoverFg":"#1e40af","hoverSolidBg":"#1140d0","hoverSubtleBg":"#dbeafe"},"critical":{"activeFg":"#7f1d1d","activeSolidBg":"#9c000b","activeSubtleBg":"#fecaca","disabledBg":"#f3f4f6","disabledBorder":"#d1d5db","disabledFg":"#6b7280","focusBorder":"#93c5fd","hoverFg":"#991b1b","hoverSolidBg":"#ad000d","hoverSubtleBg":"#fee2e2"},"default":{"activeFg":"#111827","activeSolidBg":"#0e1826","activeSubtleBg":"#f3f4f6","disabledBg":"#f3f4f6","disabledBorder":"#d1d5db","disabledFg":"#6b7280","focusBorder":"#93c5fd","hoverFg":"#111827","hoverSolidBg":"#16202f","hoverSubtleBg":"#f9fafb"},"info":{"activeFg":"#172554","activeSolidBg":"#0d259d","activeSubtleBg":"#bfdbfe","disabledBg":"#f3f4f6","disabledBorder":"#d1d5db","disabledFg":"#6b7280","focusBorder":"#93c5fd","hoverFg":"#1e3a8a","hoverSolidBg":"#1433a7","hoverSubtleBg":"#dbeafe"},"subdued":{"activeFg":"#374151","activeSolidBg":"#575e6c","activeSubtleBg":"#d1d5db","disabledBg":"#f3f4f6","disabledBorder":"#d1d5db","disabledFg":"#6b7280","focusBorder":"#93c5fd","hoverFg":"#4b5563","hoverSolidBg":"#616876","hoverSubtleBg":"#e5e7eb"},"success":{"activeFg":"#064e3b","activeSolidBg":"#006146","activeSubtleBg":"#a7f3d0","disabledBg":"#f3f4f6","disabledBorder":"#d1d5db","disabledFg":"#6b7280","focusBorder":"#93c5fd","hoverFg":"#065f46","hoverSolidBg":"#006d4e","hoverSubtleBg":"#d1fae5"},"warning":{"activeFg":"#78350f","activeSolidBg":"#974300","activeSubtleBg":"#fde68a","disabledBg":"#f3f4f6","disabledBorder":"#d1d5db","disabledFg":"#6b7280","focusBorder":"#93c5fd","hoverFg":"#92400e","hoverSolidBg":"#a64a00","hoverSubtleBg":"#fef3c7"}},"tones":{"brand":{"fg":"#1d4ed8","onSolid":"#ffffff","outlineBorder":"#93c5fd","solidBg":"#1d4ed8","subtleBg":"#eff6ff","subtleBorder":"#93c5fd"},"critical":{"fg":"#b91c1c","onSolid":"#ffffff","outlineBorder":"#fca5a5","solidBg":"#b91c1c","subtleBg":"#fef2f2","subtleBorder":"#fca5a5"},"default":{"fg":"#1f2937","onSolid":"#ffffff","outlineBorder":"#e5e7eb","solidBg":"#1f2937","subtleBg":"#ffffff","subtleBorder":"#e5e7eb"},"info":{"fg":"#1e40af","onSolid":"#ffffff","outlineBorder":"#93c5fd","solidBg":"#1e40af","subtleBg":"#eff6ff","subtleBorder":"#93c5fd"},"subdued":{"fg":"#6b7280","onSolid":"#ffffff","outlineBorder":"#d1d5db","solidBg":"#6b7280","subtleBg":"#f3f4f6","subtleBorder":"#d1d5db"},"success":{"fg":"#047857","onSolid":"#ffffff","outlineBorder":"#6ee7b7","solidBg":"#047857","subtleBg":"#ecfdf5","subtleBorder":"#6ee7b7"},"warning":{"fg":"#b45309","onSolid":"#ffffff","outlineBorder":"#fcd34d","solidBg":"#b45309","subtleBg":"#fffbeb","subtleBorder":"#fcd34d"}}},"chrome":{"accent":{"fg":"#6c41a9","graphical":"#835ac3","onSolid":"#ffffff","outlineBorder":"#835ac3","solidBg":"#7d54bd","subtleBg":"#f2edff"},"baselines":{"controlBorder":"#83888d","decorativeRule":"#dde0e3","focusRingColor":"#3b6bdf","mutedInk":"#646a70","primaryInk":"#13161c","secondaryInk":"#474e55","selectionBg":"#e9f0ff","selectionIndicator":"#1d4ed8","selectionInk":"#1d4ed8","surfaceBg":"#f9fafb"},"polarity":"LightSurface","states":{"brand":{"activeFg":"#062fc9","activeSolidBg":"#0731c7","activeSubtleBg":"#d1d9ea","disabledBg":"#edeeef","disabledBorder":"#dde0e3","disabledFg":"#646a70","focusBorder":"#3b6bdf","hoverFg":"#103fd2","hoverSolidBg":"#1140d0","hoverSubtleBg":"#dde4f4"},"critical":{"activeFg":"#9c000b","activeSolidBg":"#9c000b","activeSubtleBg":"#ead3d0","disabledBg":"#edeeef","disabledBorder":"#dde0e3","disabledFg":"#646a70","focusBorder":"#3b6bdf","hoverFg":"#ad000d","hoverSolidBg":"#ad000d","hoverSubtleBg":"#f4dfdc"},"default":{"activeFg":"#05070d","activeSolidBg":"#05070d","activeSubtleBg":"#e2e3e4","disabledBg":"#edeeef","disabledBorder":"#dde0e3","disabledFg":"#646a70","focusBorder":"#3b6bdf","hoverFg":"#0b0e14","hoverSolidBg":"#0b0e14","hoverSubtleBg":"#edeeef"},"info":{"activeFg":"#0c249f","activeSolidBg":"#0d259d","activeSubtleBg":"#d1d9ea","disabledBg":"#edeeef","disabledBorder":"#dde0e3","disabledFg":"#646a70","focusBorder":"#3b6bdf","hoverFg":"#1432a8","hoverSolidBg":"#1433a7","hoverSubtleBg":"#dde4f4"},"subdued":{"activeFg":"#343b43","activeSolidBg":"#343b43","activeSubtleBg":"#d7d9dd","disabledBg":"#edeeef","disabledBorder":"#dde0e3","disabledFg":"#646a70","focusBorder":"#3b6bdf","hoverFg":"#3d454c","hoverSolidBg":"#3d454c","hoverSubtleBg":"#e2e4e9"},"success":{"activeFg":"#006146","activeSolidBg":"#006146","activeSubtleBg":"#ceddd6","disabledBg":"#edeeef","disabledBorder":"#dde0e3","disabledFg":"#646a70","focusBorder":"#3b6bdf","hoverFg":"#006d4e","hoverSolidBg":"#006d4e","hoverSubtleBg":"#dae9e1"},"warning":{"activeFg":"#954100","activeSolidBg":"#974300","activeSubtleBg":"#e9d4ca","disabledBg":"#edeeef","disabledBorder":"#dde0e3","disabledFg":"#646a70","focusBorder":"#3b6bdf","hoverFg":"#a44900","hoverSolidBg":"#a64a00","hoverSubtleBg":"#f3e0d6"}},"tones":{"brand":{"fg":"#1d4ed8","onSolid":"#ffffff","outlineBorder":"#628ae3","solidBg":"#1d4ed8","subtleBg":"#e9f0ff","subtleBorder":"#a9c5ff"},"critical":{"fg":"#b91c1c","onSolid":"#ffffff","outlineBorder":"#ce6d63","solidBg":"#b91c1c","subtleBg":"#ffebe8","subtleBorder":"#ffada3"},"default":{"fg":"#13161c","onSolid":"#ffffff","outlineBorder":"#83888d","solidBg":"#13161c","subtleBg":"#f9fafb","subtleBorder":"#dde0e3"},"info":{"fg":"#1e40af","onSolid":"#ffffff","outlineBorder":"#6b8bd5","solidBg":"#1e40af","subtleBg":"#e9f0ff","subtleBorder":"#abc5ff"},"subdued":{"fg":"#474e55","onSolid":"#ffffff","outlineBorder":"#83888d","solidBg":"#474e55","subtleBg":"#eef0f4","subtleBorder":"#83888d"},"success":{"fg":"#047857","onSolid":"#ffffff","outlineBorder":"#649b84","solidBg":"#047857","subtleBg":"#e6f4ed","subtleBorder":"#a3d2bd"},"warning":{"fg":"#b35000","onSolid":"#ffffff","outlineBorder":"#bc7c59","solidBg":"#b45309","subtleBg":"#feece3","subtleBorder":"#f1b798"}}},"overlay":{"accent":{"fg":"#6c41a9","graphical":"#835ac3","onSolid":"#ffffff","outlineBorder":"#835ac3","solidBg":"#7d54bd","subtleBg":"#f7f4ff"},"baselines":{"controlBorder":"#918a8c","decorativeRule":"#e7e3e4","focusRingColor":"#3b6bdf","mutedInk":"#6f6668","primaryInk":"#13161c","secondaryInk":"#544a4d","selectionBg":"#f1f6ff","selectionIndicator":"#1d4ed8","selectionInk":"#1d4ed8","surfaceBg":"#ffffff"},"polarity":"LightSurface","states":{"brand":{"activeFg":"#062fc9","activeSolidBg":"#0731c7","activeSubtleBg":"#d9dfe9","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#103fd2","hoverSolidBg":"#1140d0","hoverSubtleBg":"#e5eaf4"},"critical":{"activeFg":"#9c000b","activeSolidBg":"#9c000b","activeSubtleBg":"#e9dbd9","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#ad000d","hoverSolidBg":"#ad000d","hoverSubtleBg":"#f4e7e5"},"default":{"activeFg":"#05070d","activeSolidBg":"#05070d","activeSubtleBg":"#e8e8e8","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#0b0e14","hoverSolidBg":"#0b0e14","hoverSubtleBg":"#f3f3f3"},"info":{"activeFg":"#0c249f","activeSolidBg":"#0d259d","activeSubtleBg":"#dadfe9","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#1432a8","hoverSolidBg":"#1433a7","hoverSubtleBg":"#e6eaf4"},"subdued":{"activeFg":"#42373a","activeSolidBg":"#41373a","activeSubtleBg":"#dddfe1","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#4b4144","hoverSolidBg":"#4b4144","hoverSubtleBg":"#e8eaed"},"success":{"activeFg":"#006146","activeSolidBg":"#006146","activeSubtleBg":"#d4e3db","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#006d4e","hoverSolidBg":"#006d4e","hoverSubtleBg":"#e0efe7"},"warning":{"activeFg":"#954200","activeSolidBg":"#974300","activeSubtleBg":"#e9dbd5","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#a44900","hoverSolidBg":"#a64a00","hoverSubtleBg":"#f4e7e1"}},"tones":{"brand":{"fg":"#1d4ed8","onSolid":"#ffffff","outlineBorder":"#668fe8","solidBg":"#1d4ed8","subtleBg":"#f1f6ff","subtleBorder":"#b1cbff"},"critical":{"fg":"#b91c1c","onSolid":"#ffffff","outlineBorder":"#d37267","solidBg":"#b91c1c","subtleBg":"#fff3f1","subtleBorder":"#ffb5ab"},"default":{"fg":"#13161c","onSolid":"#ffffff","outlineBorder":"#918a8c","solidBg":"#13161c","subtleBg":"#ffffff","subtleBorder":"#e7e3e4"},"info":{"fg":"#1e40af","onSolid":"#ffffff","outlineBorder":"#7090da","solidBg":"#1e40af","subtleBg":"#f2f6ff","subtleBorder":"#b2caff"},"subdued":{"fg":"#544a4d","onSolid":"#ffffff","outlineBorder":"#918a8c","solidBg":"#544a4d","subtleBg":"#f4f6f8","subtleBorder":"#918a8c"},"success":{"fg":"#047857","onSolid":"#ffffff","outlineBorder":"#69a088","solidBg":"#047857","subtleBg":"#ecfaf3","subtleBorder":"#a8d7c2"},"warning":{"fg":"#b25105","onSolid":"#ffffff","outlineBorder":"#c1805d","solidBg":"#b45309","subtleBg":"#fff3ed","subtleBorder":"#f6bc9d"}}},"region":{"accent":{"fg":"#6c41a9","graphical":"#835ac3","onSolid":"#ffffff","outlineBorder":"#835ac3","solidBg":"#7d54bd","subtleBg":"#f7f4ff"},"baselines":{"controlBorder":"#918a8c","decorativeRule":"#e7e3e4","focusRingColor":"#3b6bdf","mutedInk":"#6f6668","primaryInk":"#13161c","secondaryInk":"#544a4d","selectionBg":"#f1f6ff","selectionIndicator":"#1d4ed8","selectionInk":"#1d4ed8","surfaceBg":"#ffffff"},"polarity":"LightSurface","states":{"brand":{"activeFg":"#062fc9","activeSolidBg":"#0731c7","activeSubtleBg":"#d9dfe9","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#103fd2","hoverSolidBg":"#1140d0","hoverSubtleBg":"#e5eaf4"},"critical":{"activeFg":"#9c000b","activeSolidBg":"#9c000b","activeSubtleBg":"#e9dbd9","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#ad000d","hoverSolidBg":"#ad000d","hoverSubtleBg":"#f4e7e5"},"default":{"activeFg":"#05070d","activeSolidBg":"#05070d","activeSubtleBg":"#e8e8e8","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#0b0e14","hoverSolidBg":"#0b0e14","hoverSubtleBg":"#f3f3f3"},"info":{"activeFg":"#0c249f","activeSolidBg":"#0d259d","activeSubtleBg":"#dadfe9","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#1432a8","hoverSolidBg":"#1433a7","hoverSubtleBg":"#e6eaf4"},"subdued":{"activeFg":"#42373a","activeSolidBg":"#41373a","activeSubtleBg":"#dddfe1","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#4b4144","hoverSolidBg":"#4b4144","hoverSubtleBg":"#e8eaed"},"success":{"activeFg":"#006146","activeSolidBg":"#006146","activeSubtleBg":"#d4e3db","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#006d4e","hoverSolidBg":"#006d4e","hoverSubtleBg":"#e0efe7"},"warning":{"activeFg":"#954200","activeSolidBg":"#974300","activeSubtleBg":"#e9dbd5","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#a44900","hoverSolidBg":"#a64a00","hoverSubtleBg":"#f4e7e1"}},"tones":{"brand":{"fg":"#1d4ed8","onSolid":"#ffffff","outlineBorder":"#668fe8","solidBg":"#1d4ed8","subtleBg":"#f1f6ff","subtleBorder":"#b1cbff"},"critical":{"fg":"#b91c1c","onSolid":"#ffffff","outlineBorder":"#d37267","solidBg":"#b91c1c","subtleBg":"#fff3f1","subtleBorder":"#ffb5ab"},"default":{"fg":"#13161c","onSolid":"#ffffff","outlineBorder":"#918a8c","solidBg":"#13161c","subtleBg":"#ffffff","subtleBorder":"#e7e3e4"},"info":{"fg":"#1e40af","onSolid":"#ffffff","outlineBorder":"#7090da","solidBg":"#1e40af","subtleBg":"#f2f6ff","subtleBorder":"#b2caff"},"subdued":{"fg":"#544a4d","onSolid":"#ffffff","outlineBorder":"#918a8c","solidBg":"#544a4d","subtleBg":"#f4f6f8","subtleBorder":"#918a8c"},"success":{"fg":"#047857","onSolid":"#ffffff","outlineBorder":"#69a088","solidBg":"#047857","subtleBg":"#ecfaf3","subtleBorder":"#a8d7c2"},"warning":{"fg":"#b25105","onSolid":"#ffffff","outlineBorder":"#c1805d","solidBg":"#b45309","subtleBg":"#fff3ed","subtleBorder":"#f6bc9d"}}},"sunken":{"accent":{"fg":"#6c41a9","graphical":"#835ac3","onSolid":"#ffffff","outlineBorder":"#835ac3","solidBg":"#7d54bd","subtleBg":"#ece6f9"},"baselines":{"controlBorder":"#7f8289","decorativeRule":"#d7dade","focusRingColor":"#3b6bdf","mutedInk":"#656970","primaryInk":"#13161c","secondaryInk":"#494d55","selectionBg":"#dfeaff","selectionIndicator":"#1d4ed8","selectionInk":"#1d4ed8","surfaceBg":"#f3f4f6"},"polarity":"LightSurface","states":{"brand":{"activeFg":"#062fc9","activeSolidBg":"#0731c7","activeSubtleBg":"#c7d3eb","disabledBg":"#e7e8ea","disabledBorder":"#d7dade","disabledFg":"#656970","focusBorder":"#3b6bdf","hoverFg":"#103fd2","hoverSolidBg":"#1140d0","hoverSubtleBg":"#d3def5"},"critical":{"activeFg":"#9c000b","activeSolidBg":"#9c000b","activeSubtleBg":"#eacac6","disabledBg":"#e7e8ea","disabledBorder":"#d7dade","disabledFg":"#656970","focusBorder":"#3b6bdf","hoverFg":"#ad000d","hoverSolidBg":"#ad000d","hoverSubtleBg":"#f4d6d2"},"default":{"activeFg":"#05070d","activeSolidBg":"#05070d","activeSubtleBg":"#dcdddf","disabledBg":"#e7e8ea","disabledBorder":"#d7dade","disabledFg":"#656970","focusBorder":"#3b6bdf","hoverFg":"#0b0e14","hoverSolidBg":"#0b0e14","hoverSubtleBg":"#e7e8eb"},"info":{"activeFg":"#0c249f","activeSolidBg":"#0d259d","activeSubtleBg":"#c8d3ea","disabledBg":"#e7e8ea","disabledBorder":"#d7dade","disabledFg":"#656970","focusBorder":"#3b6bdf","hoverFg":"#1432a8","hoverSolidBg":"#1433a7","hoverSubtleBg":"#d4def4"},"subdued":{"activeFg":"#363a43","activeSolidBg":"#363a43","activeSubtleBg":"#d0d2d8","disabledBg":"#e7e8ea","disabledBorder":"#d7dade","disabledFg":"#656970","focusBorder":"#3b6bdf","hoverFg":"#40444c","hoverSolidBg":"#40444c","hoverSubtleBg":"#dbdde3"},"success":{"activeFg":"#006146","activeSolidBg":"#006146","activeSubtleBg":"#c8d7d0","disabledBg":"#e7e8ea","disabledBorder":"#d7dade","disabledFg":"#656970","focusBorder":"#3b6bdf","hoverFg":"#006d4e","hoverSolidBg":"#006d4e","hoverSubtleBg":"#d4e2db"},"warning":{"activeFg":"#8e3e00","activeSolidBg":"#974300","activeSubtleBg":"#e2cec3","disabledBg":"#e7e8ea","disabledBorder":"#d7dade","disabledFg":"#656970","focusBorder":"#3b6bdf","hoverFg":"#9d4600","hoverSolidBg":"#a64a00","hoverSubtleBg":"#ecd9d0"}},"tones":{"brand":{"fg":"#1d4ed8","onSolid":"#ffffff","outlineBorder":"#5d84dd","solidBg":"#1d4ed8","subtleBg":"#dfeaff","subtleBorder":"#a1c0ff"},"critical":{"fg":"#b91c1c","onSolid":"#ffffff","outlineBorder":"#c8685e","solidBg":"#b91c1c","subtleBg":"#fee2de","subtleBorder":"#fca69b"},"default":{"fg":"#13161c","onSolid":"#ffffff","outlineBorder":"#7f8289","solidBg":"#13161c","subtleBg":"#f3f4f6","subtleBorder":"#d7dade"},"info":{"fg":"#1e40af","onSolid":"#ffffff","outlineBorder":"#6686cf","solidBg":"#1e40af","subtleBg":"#e0eafe","subtleBorder":"#a2bfff"},"subdued":{"fg":"#494d55","onSolid":"#ffffff","outlineBorder":"#7f8289","solidBg":"#494d55","subtleBg":"#e7e9ee","subtleBorder":"#7f8289"},"success":{"fg":"#047857","onSolid":"#ffffff","outlineBorder":"#5f967e","solidBg":"#047857","subtleBg":"#e0ede7","subtleBorder":"#9dccb7"},"warning":{"fg":"#ac4d00","onSolid":"#ffffff","outlineBorder":"#b77653","solidBg":"#b45309","subtleBg":"#f7e5dc","subtleBorder":"#ebb192"}}}},"lightCodeSyntax":{"bg":"#191d24","comment":"#999fa9","fg":"#dadee6","keyword":"#9dbdff","number":"#fc9d91","punctuation":"#bca8e3","string":"#e7cc76","type":"#7ddeb6"},"meta":{"description":"Default chromatic brief reproducing Fuaran.UI.Defaults.theme.","name":"Fuaran Reference","version":"1.0.0"},"rampLabelHex":"#000000","scale":{"borderWidth":"1px","buttonPadX":"var(--fuaran-space-md, 12px)","buttonPadY":"var(--fuaran-space-sm, 8px)","chartNegativeHex":"#d3241b","chartNeutralHex":"#999999","chartPositiveHex":"#21a766","chartSeriesHex":["#1a86ac","#bf831c","#a51574","#21a766","#6454e5","#af153d","#21a2b2","#d3241b"],"focusRingOffset":"2px","focusRingWidth":"2px","fontDisplay":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontMono":"ui-monospace, \"SF Mono\", Menlo, Consolas, monospace","fontSans":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontScale":{"2xl":"24px","3xl":"28px","base":"14px","lg":"16px","sm":"13px","xl":"20px","xs":"12px"},"fontWeight":{"bold":700,"medium":500,"regular":400,"semibold":600},"lineHeight":{"normal":1.5,"relaxed":1.75,"tight":1.25},"radius":{"full":"9999px","lg":"8px","md":"6px","sm":"4px"},"spacing":{"lg":"16px","md":"12px","sm":"8px","xl":"24px","xs":"4px"}},"sequentialRampHex":["#e9f8ff","#a7dbfd","#6dbbf2","#3a9be1","#007bcb"],"spatial":{"appearanceRules":[{"appearance":"Solid","nodeKind":"button","tone":"Brand"},{"appearance":"Solid","nodeKind":"button","tone":"Critical"},{"appearance":"Outline","nodeKind":"button"},{"appearance":"Subtle","nodeKind":"badge"},{"appearance":"Subtle","nodeKind":"callout"},{"appearance":"Subtle","nodeKind":"toast"},{"appearance":"Outline","boxRole":"Section","nodeKind":"box"},{"appearance":"Plain","nodeKind":"link"}],"borderWeightPx":1,"borderWidth":"1px","boxSurfaceRules":[{"boxRole":"Main","surface":"Canvas"},{"boxRole":"Section","surface":"Region"},{"boxRole":"Navigation","surface":"Region"},{"boxRole":"Header","surface":"Region"}],"buttonSize":{"fontSize":"var(--fuaran-text-base, 14px)","padX":"var(--fuaran-space-md, 12px)","padY":"var(--fuaran-space-sm, 8px)"},"cornerRadiusPx":6,"darkSectionAuto":{"asideAutoRuleStart":"1px solid var(--fuaran-surface-rule)","sectionAutoBg":"transparent","sectionAutoBorderColor":"transparent","sectionAutoBorderWidth":"0px","sectionAutoPadding":"var(--fuaran-space-lg) 0 0","sectionAutoRadius":"0px","sectionAutoRuleTop":"1px solid var(--fuaran-surface-rule)","sectionAutoShadow":"none"},"density":"Standard","gutter":"clamp(1rem, 3vw, 2rem)","lightSectionAuto":{"asideAutoRuleStart":"1px solid var(--fuaran-surface-rule)","sectionAutoBg":"transparent","sectionAutoBorderColor":"transparent","sectionAutoBorderWidth":"0px","sectionAutoPadding":"var(--fuaran-space-lg) 0 0","sectionAutoRadius":"0px","sectionAutoRuleTop":"1px solid var(--fuaran-surface-rule)","sectionAutoShadow":"none"},"measure":"54rem","radius":{"full":"9999px","lg":"8px","md":"6px","sm":"4px"},"readingMeasureRem":54,"separation":"Rules","spacing":{"lg":"16px","md":"12px","sm":"8px","xl":"24px","xs":"4px"}},"tabIndicatorHeight":"2px","tabPaddingX":"24px","tabPaddingY":"8px","tonalDepth":0.5,"typography":{"baseSizePx":14,"controlHeight":{"lg":"2.7654rem","lgRem":2.7654,"md":"2.2939rem","mdRem":2.2939,"sm":"1.8024rem","smRem":1.8024},"displayFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","displayStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontScale":{"2xl":"24px","3xl":"28px","base":"14px","lg":"16px","sm":"13px","xl":"20px","xs":"12px"},"fontWeight":{"bold":700,"medium":500,"regular":400,"semibold":600},"lineHeight":{"normal":1.5,"relaxed":1.75,"tight":1.25},"lineHeightBias":0,"monoFamilyId":"ui-monospace, \"sf mono\", menlo, consolas, monospace","monoStack":"ui-monospace, \"SF Mono\", Menlo, Consolas, monospace","readingFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","readingStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","roles":[{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"1.6394rem","fontSizeRem":1.6394,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":700,"lineHeight":1.12,"role":"Display","trackingCss":"-0.02em","trackingEm":-0.02},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"1.4459rem","fontSizeRem":1.4459,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":700,"lineHeight":1.18,"role":"PageTitle","trackingCss":"-0.015em","trackingEm":-0.015},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"1.1593rem","fontSizeRem":1.1593,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":700,"lineHeight":1.24,"role":"Section","trackingCss":"-0.01em","trackingEm":-0.01},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"1.0791rem","fontSizeRem":1.0791,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":600,"lineHeight":1.3,"role":"Subsection","trackingCss":"0em","trackingEm":0},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"1.0032rem","fontSizeRem":1.0032,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":600,"lineHeight":1.3,"role":"MinorHeading","trackingCss":"0em","trackingEm":0},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"1.064rem","fontSizeRem":1.064,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":400,"lineHeight":1.45,"role":"Lede","trackingCss":"0em","trackingEm":0},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"0.9625rem","fontSizeRem":0.9625,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":400,"lineHeight":1.55,"role":"Body","trackingCss":"0em","trackingEm":0},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"0.8284rem","fontSizeRem":0.8284,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":500,"lineHeight":1.25,"role":"Control","trackingCss":"0em","trackingEm":0},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontFeatureSettings":"\"tnum\" 1","fontSizeCss":"0.8209rem","fontSizeRem":0.8209,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontVariantNumeric":"tabular-nums","fontWeight":500,"lineHeight":1.35,"role":"Data","trackingCss":"0em","trackingEm":0},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"0.7632rem","fontSizeRem":0.7632,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":400,"lineHeight":1.4,"role":"Caption","trackingCss":"0em","trackingEm":0},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"0.75rem","fontSizeRem":0.75,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":600,"lineHeight":1.25,"role":"Eyebrow","trackingCss":"0.06em","trackingEm":0.06},{"fontFamilyId":"ui-monospace, \"sf mono\", menlo, consolas, monospace","fontFeatureSettings":"\"tnum\" 1","fontSizeCss":"0.8061rem","fontSizeRem":0.8061,"fontStack":"ui-monospace, \"SF Mono\", Menlo, Consolas, monospace","fontVariantNumeric":"tabular-nums","fontWeight":400,"lineHeight":1.45,"role":"Code","trackingCss":"0em","trackingEm":0}],"sansFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","sansStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","scaleRatio":1.2,"trackingBiasEm":0}}"####;

#[rustfmt::skip]
const INVERTED_CHROME_THEME_JSON: &str = r####"{"$type":"ResolvedTheme","appearanceRules":[{"appearance":"Solid","nodeKind":"button","tone":"Brand"},{"appearance":"Solid","nodeKind":"button","tone":"Critical"},{"appearance":"Outline","nodeKind":"button"},{"appearance":"Subtle","nodeKind":"badge"},{"appearance":"Subtle","nodeKind":"callout"},{"appearance":"Subtle","nodeKind":"toast"},{"appearance":"Outline","boxRole":"Section","nodeKind":"box"},{"appearance":"Plain","nodeKind":"link"}],"boxSurfaceRules":[{"boxRole":"Navigation","surface":"Chrome"},{"boxRole":"Main","surface":"Canvas"},{"boxRole":"Section","surface":"Region"},{"boxRole":"Header","surface":"Region"}],"breakpoints":{"lg":"1024px","md":"768px","sm":"640px"},"buttonFontSize":"var(--fuaran-text-base, 14px)","chromaticDistribution":"Balanced","componentOverrides":[],"dark":{"canvas":{"accent":{"fg":"#ba92ff","graphical":"#a178e5","onSolid":"#ffffff","outlineBorder":"#a178e5","solidBg":"#7d54bd","subtleBg":"#211a2e"},"baselines":{"controlBorder":"#6a737e","decorativeRule":"#242a31","focusRingColor":"#80a9ff","mutedInk":"#9399a0","primaryInk":"#e9eff7","secondaryInk":"#b8bec7","selectionBg":"#121d37","selectionIndicator":"#94b6ff","selectionInk":"#94b6ff","surfaceBg":"#0c1015"},"polarity":"DarkSurface","states":{"brand":{"activeFg":"#b8cfff","activeSolidBg":"#2253de","activeSubtleBg":"#212f4f","disabledBg":"#171a1d","disabledBorder":"#242a31","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#a7c4ff","hoverSolidBg":"#2b5fea","hoverSubtleBg":"#1a2744"},"critical":{"activeFg":"#ffb9af","activeSolidBg":"#b91b1c","activeSubtleBg":"#482622","disabledBg":"#171a1d","disabledBorder":"#242a31","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#ffa79c","hoverSolidBg":"#c62c27","hoverSubtleBg":"#3d1e1a"},"default":{"activeFg":"#ffffff","activeSolidBg":"#ffffff","activeSubtleBg":"#1c2127","disabledBg":"#171a1d","disabledBorder":"#242a31","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#fafcff","hoverSolidBg":"#fafcff","hoverSubtleBg":"#14191f"},"info":{"activeFg":"#c7d9ff","activeSolidBg":"#5a89ff","activeSubtleBg":"#24304a","disabledBg":"#171a1d","disabledBorder":"#242a31","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#b6cdff","hoverSolidBg":"#4f7df6","hoverSubtleBg":"#1c283f"},"subdued":{"activeFg":"#d0d6e0","activeSolidBg":"#d0d6e0","activeSubtleBg":"#2b3139","disabledBg":"#171a1d","disabledBorder":"#242a31","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#c4cbd4","hoverSolidBg":"#c5cbd4","hoverSubtleBg":"#23292f"},"success":{"activeFg":"#7ee4bb","activeSolidBg":"#3fa680","activeSubtleBg":"#22352d","disabledBg":"#171a1d","disabledBorder":"#242a31","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#75d8b1","hoverSolidBg":"#349b76","hoverSubtleBg":"#1a2c24"},"warning":{"activeFg":"#ffb187","activeSolidBg":"#9f4700","activeSubtleBg":"#422a1e","disabledBg":"#171a1d","disabledBorder":"#242a31","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#ff9f6b","hoverSolidBg":"#ae4f00","hoverSubtleBg":"#372217"}},"tones":{"brand":{"fg":"#94b6ff","onSolid":"#ffffff","outlineBorder":"#476dc4","solidBg":"#366cf8","subtleBg":"#121d37","subtleBorder":"#244084"},"critical":{"fg":"#ff9285","onSolid":"#ffffff","outlineBorder":"#af5148","solidBg":"#d43b34","subtleBg":"#311512","subtleBorder":"#732a24"},"default":{"fg":"#e9eff7","onSolid":"#030305","outlineBorder":"#6a737e","solidBg":"#e9eff7","subtleBg":"#0c1015","subtleBorder":"#242a31"},"info":{"fg":"#a3c0ff","onSolid":"#030305","outlineBorder":"#516fb6","solidBg":"#4671e4","subtleBg":"#141e33","subtleBorder":"#2b427a"},"subdued":{"fg":"#b8bec7","onSolid":"#030305","outlineBorder":"#6a737e","solidBg":"#b8bec7","subtleBg":"#1a1f25","subtleBorder":"#6a737e"},"success":{"fg":"#6dcaa5","onSolid":"#020403","outlineBorder":"#497f68","solidBg":"#2b8e6b","subtleBg":"#12221b","subtleBorder":"#234f3e"},"warning":{"fg":"#f78f54","onSolid":"#ffffff","outlineBorder":"#9e603e","solidBg":"#bc5b18","subtleBg":"#2c190f","subtleBorder":"#67371b"}}},"chrome":{"accent":{"fg":"#ba92ff","graphical":"#a178e5","onSolid":"#ffffff","outlineBorder":"#a178e5","solidBg":"#7d54bd","subtleBg":"#261f33"},"baselines":{"controlBorder":"#707887","decorativeRule":"#2a2e36","focusRingColor":"#80a9ff","mutedInk":"#9498a0","primaryInk":"#eaeff7","secondaryInk":"#b9bec7","selectionBg":"#16223c","selectionIndicator":"#94b6ff","selectionInk":"#94b6ff","surfaceBg":"#10141c"},"polarity":"DarkSurface","states":{"brand":{"activeFg":"#b8cfff","activeSolidBg":"#2253de","activeSubtleBg":"#263554","disabledBg":"#1c1e22","disabledBorder":"#2a2e36","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#a7c4ff","hoverSolidBg":"#2b5fea","hoverSubtleBg":"#1e2c49"},"critical":{"activeFg":"#ffb9af","activeSolidBg":"#b91b1c","activeSubtleBg":"#4d2b27","disabledBg":"#1c1e22","disabledBorder":"#2a2e36","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#ffa79c","hoverSolidBg":"#c62c27","hoverSubtleBg":"#42231f"},"default":{"activeFg":"#ffffff","activeSolidBg":"#ffffff","activeSubtleBg":"#20252f","disabledBg":"#1c1e22","disabledBorder":"#2a2e36","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#fafcff","hoverSolidBg":"#fafcff","hoverSubtleBg":"#191d26"},"info":{"activeFg":"#c7d9ff","activeSolidBg":"#5a89ff","activeSubtleBg":"#29354f","disabledBg":"#1c1e22","disabledBorder":"#2a2e36","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#b6cdff","hoverSolidBg":"#4f7df6","hoverSubtleBg":"#222c44"},"subdued":{"activeFg":"#d1d6e0","activeSolidBg":"#d1d6e0","activeSubtleBg":"#32363e","disabledBg":"#1c1e22","disabledBorder":"#2a2e36","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#c6cbd4","hoverSolidBg":"#c6cbd4","hoverSubtleBg":"#292d35"},"success":{"activeFg":"#7ee4bb","activeSolidBg":"#3fa680","activeSubtleBg":"#273b32","disabledBg":"#1c1e22","disabledBorder":"#2a2e36","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#75d8b1","hoverSolidBg":"#349b76","hoverSubtleBg":"#1f3129"},"warning":{"activeFg":"#ffb187","activeSolidBg":"#9f4700","activeSubtleBg":"#473023","disabledBg":"#1c1e22","disabledBorder":"#2a2e36","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#ff9f6b","hoverSolidBg":"#ae4f00","hoverSubtleBg":"#3d271c"}},"tones":{"brand":{"fg":"#94b6ff","onSolid":"#ffffff","outlineBorder":"#4d73ca","solidBg":"#366cf8","subtleBg":"#16223c","subtleBorder":"#29468b"},"critical":{"fg":"#ff9285","onSolid":"#ffffff","outlineBorder":"#b5574e","solidBg":"#d43b34","subtleBg":"#361a17","subtleBorder":"#793029"},"default":{"fg":"#eaeff7","onSolid":"#030305","outlineBorder":"#707887","solidBg":"#eaeff7","subtleBg":"#10141c","subtleBorder":"#2a2e36"},"info":{"fg":"#a3c0ff","onSolid":"#030305","outlineBorder":"#5675bd","solidBg":"#4671e4","subtleBg":"#192238","subtleBorder":"#304780"},"subdued":{"fg":"#b9bec7","onSolid":"#030305","outlineBorder":"#707887","solidBg":"#b9bec7","subtleBg":"#20232a","subtleBorder":"#707887"},"success":{"fg":"#6dcaa5","onSolid":"#020403","outlineBorder":"#4e856e","solidBg":"#2b8e6b","subtleBg":"#172720","subtleBorder":"#295543"},"warning":{"fg":"#f78f54","onSolid":"#ffffff","outlineBorder":"#a56643","solidBg":"#bc5b18","subtleBg":"#311e14","subtleBorder":"#6d3c20"}}},"overlay":{"accent":{"fg":"#ba92ff","graphical":"#a178e5","onSolid":"#ffffff","outlineBorder":"#a178e5","solidBg":"#7d54bd","subtleBg":"#2f283d"},"baselines":{"controlBorder":"#7a8491","decorativeRule":"#333840","focusRingColor":"#80a9ff","mutedInk":"#9499a0","primaryInk":"#e9eff7","secondaryInk":"#b8bec7","selectionBg":"#1f2c46","selectionIndicator":"#94b6ff","selectionInk":"#94b6ff","surfaceBg":"#181d24"},"polarity":"DarkSurface","states":{"brand":{"activeFg":"#b8cfff","activeSolidBg":"#2253de","activeSubtleBg":"#2f3f5f","disabledBg":"#25282b","disabledBorder":"#333840","disabledFg":"#9499a0","focusBorder":"#80a9ff","hoverFg":"#a7c4ff","hoverSolidBg":"#2b5fea","hoverSubtleBg":"#283653"},"critical":{"activeFg":"#ffb9af","activeSolidBg":"#b91b1c","activeSubtleBg":"#58342f","disabledBg":"#25282b","disabledBorder":"#333840","disabledFg":"#9499a0","focusBorder":"#80a9ff","hoverFg":"#ffa79c","hoverSolidBg":"#c62c27","hoverSubtleBg":"#4c2c28"},"default":{"activeFg":"#ffffff","activeSolidBg":"#ffffff","activeSubtleBg":"#292f38","disabledBg":"#25282b","disabledBorder":"#333840","disabledFg":"#9499a0","focusBorder":"#80a9ff","hoverFg":"#fafcff","hoverSolidBg":"#fafcff","hoverSubtleBg":"#21272e"},"info":{"activeFg":"#c7d9ff","activeSolidBg":"#5a89ff","activeSubtleBg":"#333f5a","disabledBg":"#25282b","disabledBorder":"#333840","disabledFg":"#9499a0","focusBorder":"#80a9ff","hoverFg":"#b6cdff","hoverSolidBg":"#4f7df6","hoverSubtleBg":"#2b364f"},"subdued":{"activeFg":"#d0d6e0","activeSolidBg":"#d0d6e0","activeSubtleBg":"#3a4048","disabledBg":"#25282b","disabledBorder":"#333840","disabledFg":"#9499a0","focusBorder":"#80a9ff","hoverFg":"#c4cbd4","hoverSolidBg":"#c5cbd4","hoverSubtleBg":"#32373e"},"success":{"activeFg":"#7ee4bb","activeSolidBg":"#3fa680","activeSubtleBg":"#31443b","disabledBg":"#25282b","disabledBorder":"#333840","disabledFg":"#9499a0","focusBorder":"#80a9ff","hoverFg":"#75d8b1","hoverSolidBg":"#349b76","hoverSubtleBg":"#293b33"},"warning":{"activeFg":"#ffb187","activeSolidBg":"#9f4700","activeSubtleBg":"#51392d","disabledBg":"#25282b","disabledBorder":"#333840","disabledFg":"#9499a0","focusBorder":"#80a9ff","hoverFg":"#ff9f6b","hoverSolidBg":"#ae4f00","hoverSubtleBg":"#473125"}},"tones":{"brand":{"fg":"#94b6ff","onSolid":"#ffffff","outlineBorder":"#577fd7","solidBg":"#366cf8","subtleBg":"#1f2c46","subtleBorder":"#335197"},"critical":{"fg":"#ff9285","onSolid":"#ffffff","outlineBorder":"#c26359","solidBg":"#d43b34","subtleBg":"#40231f","subtleBorder":"#853a33"},"default":{"fg":"#e9eff7","onSolid":"#030305","outlineBorder":"#7a8491","solidBg":"#e9eff7","subtleBg":"#181d24","subtleBorder":"#333840"},"info":{"fg":"#a3c0ff","onSolid":"#030305","outlineBorder":"#6180c9","solidBg":"#4671e4","subtleBg":"#222c42","subtleBorder":"#3a528c"},"subdued":{"fg":"#b8bec7","onSolid":"#030305","outlineBorder":"#7a8491","solidBg":"#b8bec7","subtleBg":"#282d33","subtleBorder":"#7a8491"},"success":{"fg":"#6dcaa5","onSolid":"#020403","outlineBorder":"#5a9079","solidBg":"#2b8e6b","subtleBg":"#203029","subtleBorder":"#335f4d"},"warning":{"fg":"#f78f54","onSolid":"#ffffff","outlineBorder":"#b1714e","solidBg":"#bc5b18","subtleBg":"#3b271d","subtleBorder":"#78462a"}}},"region":{"accent":{"fg":"#ba92ff","graphical":"#a178e5","onSolid":"#ffffff","outlineBorder":"#a178e5","solidBg":"#7d54bd","subtleBg":"#2b2438"},"baselines":{"controlBorder":"#757f8b","decorativeRule":"#2e343b","focusRingColor":"#80a9ff","mutedInk":"#9399a0","primaryInk":"#e9eff7","secondaryInk":"#b8bec7","selectionBg":"#1b2742","selectionIndicator":"#94b6ff","selectionInk":"#94b6ff","surfaceBg":"#14191f"},"polarity":"DarkSurface","states":{"brand":{"activeFg":"#b8cfff","activeSolidBg":"#2253de","activeSubtleBg":"#2b3a5b","disabledBg":"#202327","disabledBorder":"#2e343b","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#a7c4ff","hoverSolidBg":"#2b5fea","hoverSubtleBg":"#23314f"},"critical":{"activeFg":"#ffb9af","activeSolidBg":"#b91b1c","activeSubtleBg":"#52302b","disabledBg":"#202327","disabledBorder":"#2e343b","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#ffa79c","hoverSolidBg":"#c62c27","hoverSubtleBg":"#472823"},"default":{"activeFg":"#ffffff","activeSolidBg":"#ffffff","activeSubtleBg":"#252b32","disabledBg":"#202327","disabledBorder":"#2e343b","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#fafcff","hoverSolidBg":"#fafcff","hoverSubtleBg":"#1d2229"},"info":{"activeFg":"#c7d9ff","activeSolidBg":"#5a89ff","activeSubtleBg":"#2f3a55","disabledBg":"#202327","disabledBorder":"#2e343b","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#b6cdff","hoverSolidBg":"#4f7df6","hoverSubtleBg":"#273149"},"subdued":{"activeFg":"#d0d6e0","activeSolidBg":"#d0d6e0","activeSubtleBg":"#353b44","disabledBg":"#202327","disabledBorder":"#2e343b","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#c4cbd4","hoverSolidBg":"#c5cbd4","hoverSubtleBg":"#2c323a"},"success":{"activeFg":"#7ee4bb","activeSolidBg":"#3fa680","activeSubtleBg":"#2c4037","disabledBg":"#202327","disabledBorder":"#2e343b","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#75d8b1","hoverSolidBg":"#349b76","hoverSubtleBg":"#25362f"},"warning":{"activeFg":"#ffb187","activeSolidBg":"#9f4700","activeSubtleBg":"#4c3528","disabledBg":"#202327","disabledBorder":"#2e343b","disabledFg":"#9399a0","focusBorder":"#80a9ff","hoverFg":"#ff9f6b","hoverSolidBg":"#ae4f00","hoverSubtleBg":"#422c20"}},"tones":{"brand":{"fg":"#94b6ff","onSolid":"#ffffff","outlineBorder":"#5279d1","solidBg":"#366cf8","subtleBg":"#1b2742","subtleBorder":"#2e4c91"},"critical":{"fg":"#ff9285","onSolid":"#ffffff","outlineBorder":"#bc5d53","solidBg":"#d43b34","subtleBg":"#3b1f1b","subtleBorder":"#80352f"},"default":{"fg":"#e9eff7","onSolid":"#030305","outlineBorder":"#757f8b","solidBg":"#e9eff7","subtleBg":"#14191f","subtleBorder":"#2e343b"},"info":{"fg":"#a3c0ff","onSolid":"#030305","outlineBorder":"#5c7bc3","solidBg":"#4671e4","subtleBg":"#1e273d","subtleBorder":"#364d86"},"subdued":{"fg":"#b8bec7","onSolid":"#030305","outlineBorder":"#757f8b","solidBg":"#b8bec7","subtleBg":"#23282f","subtleBorder":"#757f8b"},"success":{"fg":"#6dcaa5","onSolid":"#020403","outlineBorder":"#548b74","solidBg":"#2b8e6b","subtleBg":"#1c2c25","subtleBorder":"#2e5a48"},"warning":{"fg":"#f78f54","onSolid":"#ffffff","outlineBorder":"#ab6c49","solidBg":"#bc5b18","subtleBg":"#362318","subtleBorder":"#734226"}}},"sunken":{"accent":{"fg":"#ba92ff","graphical":"#a178e5","onSolid":"#ffffff","outlineBorder":"#a178e5","solidBg":"#7d54bd","subtleBg":"#1a1326"},"baselines":{"controlBorder":"#636973","decorativeRule":"#1e2228","focusRingColor":"#80a9ff","mutedInk":"#9498a0","primaryInk":"#eaeff7","secondaryInk":"#b9bec7","selectionBg":"#0b162e","selectionIndicator":"#94b6ff","selectionInk":"#94b6ff","surfaceBg":"#07090d"},"polarity":"DarkSurface","states":{"brand":{"activeFg":"#b8cfff","activeSolidBg":"#2253de","activeSubtleBg":"#1a2845","disabledBg":"#111316","disabledBorder":"#1e2228","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#a7c4ff","hoverSolidBg":"#2b5fea","hoverSubtleBg":"#131f3a"},"critical":{"activeFg":"#ffb9af","activeSolidBg":"#b91b1c","activeSubtleBg":"#3e1e1a","disabledBg":"#111316","disabledBorder":"#1e2228","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#ffa79c","hoverSolidBg":"#c62c27","hoverSubtleBg":"#341613"},"default":{"activeFg":"#ffffff","activeSolidBg":"#ffffff","activeSubtleBg":"#16191f","disabledBg":"#111316","disabledBorder":"#1e2228","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#fafcff","hoverSolidBg":"#fafcff","hoverSubtleBg":"#0f1116"},"info":{"activeFg":"#c7d9ff","activeSolidBg":"#5a89ff","activeSubtleBg":"#1c2842","disabledBg":"#111316","disabledBorder":"#1e2228","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#b6cdff","hoverSolidBg":"#4f7df6","hoverSubtleBg":"#151f37"},"subdued":{"activeFg":"#d1d6e0","activeSolidBg":"#d1d6e0","activeSubtleBg":"#252930","disabledBg":"#111316","disabledBorder":"#1e2228","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#c6cbd4","hoverSolidBg":"#c6cbd4","hoverSubtleBg":"#1d2027"},"success":{"activeFg":"#7ee4bb","activeSolidBg":"#3fa680","activeSubtleBg":"#1a2e25","disabledBg":"#111316","disabledBorder":"#1e2228","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#75d8b1","hoverSolidBg":"#349b76","hoverSubtleBg":"#13251d"},"warning":{"activeFg":"#ffb187","activeSolidBg":"#9f4700","activeSubtleBg":"#392316","disabledBg":"#111316","disabledBorder":"#1e2228","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#ff9f6b","hoverSolidBg":"#ae4f00","hoverSubtleBg":"#2f1b10"}},"tones":{"brand":{"fg":"#94b6ff","onSolid":"#ffffff","outlineBorder":"#3f64b9","solidBg":"#366cf8","subtleBg":"#0b162e","subtleBorder":"#1c377b"},"critical":{"fg":"#ff9285","onSolid":"#ffffff","outlineBorder":"#a4483f","solidBg":"#d43b34","subtleBg":"#280e0b","subtleBorder":"#69211c"},"default":{"fg":"#eaeff7","onSolid":"#030305","outlineBorder":"#636973","solidBg":"#eaeff7","subtleBg":"#07090d","subtleBorder":"#1e2228"},"info":{"fg":"#a3c0ff","onSolid":"#030305","outlineBorder":"#4865ac","solidBg":"#4671e4","subtleBg":"#0d162b","subtleBorder":"#233971"},"subdued":{"fg":"#b9bec7","onSolid":"#030305","outlineBorder":"#636973","solidBg":"#b9bec7","subtleBg":"#14171d","subtleBorder":"#636973"},"success":{"fg":"#6dcaa5","onSolid":"#020403","outlineBorder":"#3f755f","solidBg":"#2b8e6b","subtleBg":"#0b1b14","subtleBorder":"#1a4636"},"warning":{"fg":"#f78f54","onSolid":"#ffffff","outlineBorder":"#945734","solidBg":"#bc5b18","subtleBg":"#241208","subtleBorder":"#5e2e11"}}}},"darkCodeSyntax":{"bg":"#0b0e15","comment":"#999fa9","fg":"#dadee6","keyword":"#9dbdff","number":"#fc9d91","punctuation":"#bca8e3","string":"#e7cc76","type":"#7ddeb6"},"defaultAppearance":"Plain","designLanguageId":"fuaran-reference","designLanguageVersion":"1.0.0","divergingRampHex":["#2686cb","#92badd","#f0eeea","#dfa69c","#c45c51"],"focusRingStyle":"solid","invariants":[{"kind":"ContrastFloor","minRatio":4.5,"role":"body-text"},{"kind":"ChartSeriesDistinct"},{"easing":"ease-out","kind":"MotionVoice","maxDurationMs":200,"weight":0.5},{"includeCvd":true,"kind":"PerceptualSeparation","minDeltaE":18,"roleA":"tone.brand","roleB":"tone.critical"},{"kind":"LightnessEnvelope","max":1,"min":0.94,"token":"surface-bg"},{"kind":"ChromaEnvelope","max":0.03,"token":"surface-bg"},{"kind":"RampValid","labelToken":"chart.ramp.label-ink","rampToken":"sequential"},{"kind":"RampValid","labelToken":"chart.ramp.label-ink","rampKind":"Diverging","rampToken":"diverging"}],"legacyActiveBorders":{"brand":"#3b82f6","critical":"#ef4444","default":"#9ca3af","info":"#3b82f6","subdued":"#6b7280","success":"#10b981","warning":"#f59e0b"},"legacyHoverBorders":{"brand":"#60a5fa","critical":"#f87171","default":"#d1d5db","info":"#60a5fa","subdued":"#9ca3af","success":"#34d399","warning":"#fbbf24"},"light":{"canvas":{"accent":{"fg":"#6c41a9","graphical":"#835ac3","onSolid":"#ffffff","outlineBorder":"#835ac3","solidBg":"#7d54bd","subtleBg":"#f7f4ff"},"baselines":{"controlBorder":"#d1d5db","decorativeRule":"#e5e7eb","focusRingColor":"#93c5fd","mutedInk":"#6b7280","primaryInk":"#1f2937","secondaryInk":"#6b7280","selectionBg":"#eff6ff","selectionIndicator":"#1d4ed8","selectionInk":"#1d4ed8","surfaceBg":"#ffffff"},"polarity":"LightSurface","states":{"brand":{"activeFg":"#1e3a8a","activeSolidBg":"#0731c7","activeSubtleBg":"#bfdbfe","disabledBg":"#f3f4f6","disabledBorder":"#d1d5db","disabledFg":"#6b7280","focusBorder":"#93c5fd","hoverFg":"#1e40af","hoverSolidBg":"#1140d0","hoverSubtleBg":"#dbeafe"},"critical":{"activeFg":"#7f1d1d","activeSolidBg":"#9c000b","activeSubtleBg":"#fecaca","disabledBg":"#f3f4f6","disabledBorder":"#d1d5db","disabledFg":"#6b7280","focusBorder":"#93c5fd","hoverFg":"#991b1b","hoverSolidBg":"#ad000d","hoverSubtleBg":"#fee2e2"},"default":{"activeFg":"#111827","activeSolidBg":"#0e1826","activeSubtleBg":"#f3f4f6","disabledBg":"#f3f4f6","disabledBorder":"#d1d5db","disabledFg":"#6b7280","focusBorder":"#93c5fd","hoverFg":"#111827","hoverSolidBg":"#16202f","hoverSubtleBg":"#f9fafb"},"info":{"activeFg":"#172554","activeSolidBg":"#0d259d","activeSubtleBg":"#bfdbfe","disabledBg":"#f3f4f6","disabledBorder":"#d1d5db","disabledFg":"#6b7280","focusBorder":"#93c5fd","hoverFg":"#1e3a8a","hoverSolidBg":"#1433a7","hoverSubtleBg":"#dbeafe"},"subdued":{"activeFg":"#374151","activeSolidBg":"#575e6c","activeSubtleBg":"#d1d5db","disabledBg":"#f3f4f6","disabledBorder":"#d1d5db","disabledFg":"#6b7280","focusBorder":"#93c5fd","hoverFg":"#4b5563","hoverSolidBg":"#616876","hoverSubtleBg":"#e5e7eb"},"success":{"activeFg":"#064e3b","activeSolidBg":"#006146","activeSubtleBg":"#a7f3d0","disabledBg":"#f3f4f6","disabledBorder":"#d1d5db","disabledFg":"#6b7280","focusBorder":"#93c5fd","hoverFg":"#065f46","hoverSolidBg":"#006d4e","hoverSubtleBg":"#d1fae5"},"warning":{"activeFg":"#78350f","activeSolidBg":"#974300","activeSubtleBg":"#fde68a","disabledBg":"#f3f4f6","disabledBorder":"#d1d5db","disabledFg":"#6b7280","focusBorder":"#93c5fd","hoverFg":"#92400e","hoverSolidBg":"#a64a00","hoverSubtleBg":"#fef3c7"}},"tones":{"brand":{"fg":"#1d4ed8","onSolid":"#ffffff","outlineBorder":"#93c5fd","solidBg":"#1d4ed8","subtleBg":"#eff6ff","subtleBorder":"#93c5fd"},"critical":{"fg":"#b91c1c","onSolid":"#ffffff","outlineBorder":"#fca5a5","solidBg":"#b91c1c","subtleBg":"#fef2f2","subtleBorder":"#fca5a5"},"default":{"fg":"#1f2937","onSolid":"#ffffff","outlineBorder":"#e5e7eb","solidBg":"#1f2937","subtleBg":"#ffffff","subtleBorder":"#e5e7eb"},"info":{"fg":"#1e40af","onSolid":"#ffffff","outlineBorder":"#93c5fd","solidBg":"#1e40af","subtleBg":"#eff6ff","subtleBorder":"#93c5fd"},"subdued":{"fg":"#6b7280","onSolid":"#ffffff","outlineBorder":"#d1d5db","solidBg":"#6b7280","subtleBg":"#f3f4f6","subtleBorder":"#d1d5db"},"success":{"fg":"#047857","onSolid":"#ffffff","outlineBorder":"#6ee7b7","solidBg":"#047857","subtleBg":"#ecfdf5","subtleBorder":"#6ee7b7"},"warning":{"fg":"#b45309","onSolid":"#ffffff","outlineBorder":"#fcd34d","solidBg":"#b45309","subtleBg":"#fffbeb","subtleBorder":"#fcd34d"}}},"chrome":{"accent":{"fg":"#ba92ff","graphical":"#a178e5","onSolid":"#ffffff","outlineBorder":"#a178e5","solidBg":"#7d54bd","subtleBg":"#2d263b"},"baselines":{"controlBorder":"#798190","decorativeRule":"#32363d","focusRingColor":"#80a9ff","mutedInk":"#9498a0","primaryInk":"#eaeff7","secondaryInk":"#b9bec7","selectionBg":"#1d2944","selectionIndicator":"#94b6ff","selectionInk":"#94b6ff","surfaceBg":"#101a2f"},"polarity":"DarkSurface","states":{"brand":{"activeFg":"#b8cfff","activeSolidBg":"#2253de","activeSubtleBg":"#2d3c5d","disabledBg":"#232529","disabledBorder":"#32363d","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#a7c4ff","hoverSolidBg":"#2b5fea","hoverSubtleBg":"#263351"},"critical":{"activeFg":"#ffb9af","activeSolidBg":"#b91b1c","activeSubtleBg":"#56322d","disabledBg":"#232529","disabledBorder":"#32363d","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#ffa79c","hoverSolidBg":"#c62c27","hoverSubtleBg":"#4a2a26"},"default":{"activeFg":"#ffffff","activeSolidBg":"#ffffff","activeSubtleBg":"#202c46","disabledBg":"#232529","disabledBorder":"#32363d","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#fafcff","hoverSolidBg":"#fafcff","hoverSubtleBg":"#18233b"},"info":{"activeFg":"#c7d9ff","activeSolidBg":"#5a89ff","activeSubtleBg":"#313d58","disabledBg":"#232529","disabledBorder":"#32363d","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#b6cdff","hoverSolidBg":"#4f7df6","hoverSubtleBg":"#29344d"},"subdued":{"activeFg":"#d1d6e0","activeSolidBg":"#d1d6e0","activeSubtleBg":"#393d46","disabledBg":"#232529","disabledBorder":"#32363d","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#c6cbd4","hoverSolidBg":"#c6cbd4","hoverSubtleBg":"#31343c"},"success":{"activeFg":"#7ee4bb","activeSolidBg":"#3fa680","activeSubtleBg":"#2f4239","disabledBg":"#232529","disabledBorder":"#32363d","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#75d8b1","hoverSolidBg":"#349b76","hoverSubtleBg":"#273831"},"warning":{"activeFg":"#ffb187","activeSolidBg":"#9f4700","activeSubtleBg":"#4e372b","disabledBg":"#232529","disabledBorder":"#32363d","disabledFg":"#9498a0","focusBorder":"#80a9ff","hoverFg":"#ff9f6b","hoverSolidBg":"#ae4f00","hoverSubtleBg":"#442e23"}},"tones":{"brand":{"fg":"#94b6ff","onSolid":"#ffffff","outlineBorder":"#557cd4","solidBg":"#366cf8","subtleBg":"#1d2944","subtleBorder":"#304e94"},"critical":{"fg":"#ff9285","onSolid":"#ffffff","outlineBorder":"#bf6056","solidBg":"#d43b34","subtleBg":"#3e211d","subtleBorder":"#833831"},"default":{"fg":"#eaeff7","onSolid":"#030305","outlineBorder":"#798190","solidBg":"#eaeff7","subtleBg":"#101a2f","subtleBorder":"#32363d"},"info":{"fg":"#a3c0ff","onSolid":"#030305","outlineBorder":"#5e7dc7","solidBg":"#4671e4","subtleBg":"#202a40","subtleBorder":"#385089"},"subdued":{"fg":"#b9bec7","onSolid":"#030305","outlineBorder":"#798190","solidBg":"#b9bec7","subtleBg":"#272a31","subtleBorder":"#798190"},"success":{"fg":"#6dcaa5","onSolid":"#020403","outlineBorder":"#578e77","solidBg":"#2b8e6b","subtleBg":"#1e2e27","subtleBorder":"#315d4b"},"warning":{"fg":"#f78f54","onSolid":"#ffffff","outlineBorder":"#ae6f4c","solidBg":"#bc5b18","subtleBg":"#38251b","subtleBorder":"#764428"}}},"overlay":{"accent":{"fg":"#6c41a9","graphical":"#835ac3","onSolid":"#ffffff","outlineBorder":"#835ac3","solidBg":"#7d54bd","subtleBg":"#f7f4ff"},"baselines":{"controlBorder":"#918a8c","decorativeRule":"#e7e3e4","focusRingColor":"#3b6bdf","mutedInk":"#6f6668","primaryInk":"#13161c","secondaryInk":"#544a4d","selectionBg":"#f1f6ff","selectionIndicator":"#1d4ed8","selectionInk":"#1d4ed8","surfaceBg":"#ffffff"},"polarity":"LightSurface","states":{"brand":{"activeFg":"#062fc9","activeSolidBg":"#0731c7","activeSubtleBg":"#d9dfe9","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#103fd2","hoverSolidBg":"#1140d0","hoverSubtleBg":"#e5eaf4"},"critical":{"activeFg":"#9c000b","activeSolidBg":"#9c000b","activeSubtleBg":"#e9dbd9","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#ad000d","hoverSolidBg":"#ad000d","hoverSubtleBg":"#f4e7e5"},"default":{"activeFg":"#05070d","activeSolidBg":"#05070d","activeSubtleBg":"#e8e8e8","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#0b0e14","hoverSolidBg":"#0b0e14","hoverSubtleBg":"#f3f3f3"},"info":{"activeFg":"#0c249f","activeSolidBg":"#0d259d","activeSubtleBg":"#dadfe9","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#1432a8","hoverSolidBg":"#1433a7","hoverSubtleBg":"#e6eaf4"},"subdued":{"activeFg":"#42373a","activeSolidBg":"#41373a","activeSubtleBg":"#dddfe1","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#4b4144","hoverSolidBg":"#4b4144","hoverSubtleBg":"#e8eaed"},"success":{"activeFg":"#006146","activeSolidBg":"#006146","activeSubtleBg":"#d4e3db","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#006d4e","hoverSolidBg":"#006d4e","hoverSubtleBg":"#e0efe7"},"warning":{"activeFg":"#954200","activeSolidBg":"#974300","activeSubtleBg":"#e9dbd5","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#a44900","hoverSolidBg":"#a64a00","hoverSubtleBg":"#f4e7e1"}},"tones":{"brand":{"fg":"#1d4ed8","onSolid":"#ffffff","outlineBorder":"#668fe8","solidBg":"#1d4ed8","subtleBg":"#f1f6ff","subtleBorder":"#b1cbff"},"critical":{"fg":"#b91c1c","onSolid":"#ffffff","outlineBorder":"#d37267","solidBg":"#b91c1c","subtleBg":"#fff3f1","subtleBorder":"#ffb5ab"},"default":{"fg":"#13161c","onSolid":"#ffffff","outlineBorder":"#918a8c","solidBg":"#13161c","subtleBg":"#ffffff","subtleBorder":"#e7e3e4"},"info":{"fg":"#1e40af","onSolid":"#ffffff","outlineBorder":"#7090da","solidBg":"#1e40af","subtleBg":"#f2f6ff","subtleBorder":"#b2caff"},"subdued":{"fg":"#544a4d","onSolid":"#ffffff","outlineBorder":"#918a8c","solidBg":"#544a4d","subtleBg":"#f4f6f8","subtleBorder":"#918a8c"},"success":{"fg":"#047857","onSolid":"#ffffff","outlineBorder":"#69a088","solidBg":"#047857","subtleBg":"#ecfaf3","subtleBorder":"#a8d7c2"},"warning":{"fg":"#b25105","onSolid":"#ffffff","outlineBorder":"#c1805d","solidBg":"#b45309","subtleBg":"#fff3ed","subtleBorder":"#f6bc9d"}}},"region":{"accent":{"fg":"#6c41a9","graphical":"#835ac3","onSolid":"#ffffff","outlineBorder":"#835ac3","solidBg":"#7d54bd","subtleBg":"#f7f4ff"},"baselines":{"controlBorder":"#918a8c","decorativeRule":"#e7e3e4","focusRingColor":"#3b6bdf","mutedInk":"#6f6668","primaryInk":"#13161c","secondaryInk":"#544a4d","selectionBg":"#f1f6ff","selectionIndicator":"#1d4ed8","selectionInk":"#1d4ed8","surfaceBg":"#ffffff"},"polarity":"LightSurface","states":{"brand":{"activeFg":"#062fc9","activeSolidBg":"#0731c7","activeSubtleBg":"#d9dfe9","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#103fd2","hoverSolidBg":"#1140d0","hoverSubtleBg":"#e5eaf4"},"critical":{"activeFg":"#9c000b","activeSolidBg":"#9c000b","activeSubtleBg":"#e9dbd9","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#ad000d","hoverSolidBg":"#ad000d","hoverSubtleBg":"#f4e7e5"},"default":{"activeFg":"#05070d","activeSolidBg":"#05070d","activeSubtleBg":"#e8e8e8","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#0b0e14","hoverSolidBg":"#0b0e14","hoverSubtleBg":"#f3f3f3"},"info":{"activeFg":"#0c249f","activeSolidBg":"#0d259d","activeSubtleBg":"#dadfe9","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#1432a8","hoverSolidBg":"#1433a7","hoverSubtleBg":"#e6eaf4"},"subdued":{"activeFg":"#42373a","activeSolidBg":"#41373a","activeSubtleBg":"#dddfe1","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#4b4144","hoverSolidBg":"#4b4144","hoverSubtleBg":"#e8eaed"},"success":{"activeFg":"#006146","activeSolidBg":"#006146","activeSubtleBg":"#d4e3db","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#006d4e","hoverSolidBg":"#006d4e","hoverSubtleBg":"#e0efe7"},"warning":{"activeFg":"#954200","activeSolidBg":"#974300","activeSubtleBg":"#e9dbd5","disabledBg":"#f3f3f3","disabledBorder":"#e7e3e4","disabledFg":"#6f6668","focusBorder":"#3b6bdf","hoverFg":"#a44900","hoverSolidBg":"#a64a00","hoverSubtleBg":"#f4e7e1"}},"tones":{"brand":{"fg":"#1d4ed8","onSolid":"#ffffff","outlineBorder":"#668fe8","solidBg":"#1d4ed8","subtleBg":"#f1f6ff","subtleBorder":"#b1cbff"},"critical":{"fg":"#b91c1c","onSolid":"#ffffff","outlineBorder":"#d37267","solidBg":"#b91c1c","subtleBg":"#fff3f1","subtleBorder":"#ffb5ab"},"default":{"fg":"#13161c","onSolid":"#ffffff","outlineBorder":"#918a8c","solidBg":"#13161c","subtleBg":"#ffffff","subtleBorder":"#e7e3e4"},"info":{"fg":"#1e40af","onSolid":"#ffffff","outlineBorder":"#7090da","solidBg":"#1e40af","subtleBg":"#f2f6ff","subtleBorder":"#b2caff"},"subdued":{"fg":"#544a4d","onSolid":"#ffffff","outlineBorder":"#918a8c","solidBg":"#544a4d","subtleBg":"#f4f6f8","subtleBorder":"#918a8c"},"success":{"fg":"#047857","onSolid":"#ffffff","outlineBorder":"#69a088","solidBg":"#047857","subtleBg":"#ecfaf3","subtleBorder":"#a8d7c2"},"warning":{"fg":"#b25105","onSolid":"#ffffff","outlineBorder":"#c1805d","solidBg":"#b45309","subtleBg":"#fff3ed","subtleBorder":"#f6bc9d"}}},"sunken":{"accent":{"fg":"#6c41a9","graphical":"#835ac3","onSolid":"#ffffff","outlineBorder":"#835ac3","solidBg":"#7d54bd","subtleBg":"#ece6f9"},"baselines":{"controlBorder":"#7f8289","decorativeRule":"#d7dade","focusRingColor":"#3b6bdf","mutedInk":"#656970","primaryInk":"#13161c","secondaryInk":"#494d55","selectionBg":"#dfeaff","selectionIndicator":"#1d4ed8","selectionInk":"#1d4ed8","surfaceBg":"#f3f4f6"},"polarity":"LightSurface","states":{"brand":{"activeFg":"#062fc9","activeSolidBg":"#0731c7","activeSubtleBg":"#c7d3eb","disabledBg":"#e7e8ea","disabledBorder":"#d7dade","disabledFg":"#656970","focusBorder":"#3b6bdf","hoverFg":"#103fd2","hoverSolidBg":"#1140d0","hoverSubtleBg":"#d3def5"},"critical":{"activeFg":"#9c000b","activeSolidBg":"#9c000b","activeSubtleBg":"#eacac6","disabledBg":"#e7e8ea","disabledBorder":"#d7dade","disabledFg":"#656970","focusBorder":"#3b6bdf","hoverFg":"#ad000d","hoverSolidBg":"#ad000d","hoverSubtleBg":"#f4d6d2"},"default":{"activeFg":"#05070d","activeSolidBg":"#05070d","activeSubtleBg":"#dcdddf","disabledBg":"#e7e8ea","disabledBorder":"#d7dade","disabledFg":"#656970","focusBorder":"#3b6bdf","hoverFg":"#0b0e14","hoverSolidBg":"#0b0e14","hoverSubtleBg":"#e7e8eb"},"info":{"activeFg":"#0c249f","activeSolidBg":"#0d259d","activeSubtleBg":"#c8d3ea","disabledBg":"#e7e8ea","disabledBorder":"#d7dade","disabledFg":"#656970","focusBorder":"#3b6bdf","hoverFg":"#1432a8","hoverSolidBg":"#1433a7","hoverSubtleBg":"#d4def4"},"subdued":{"activeFg":"#363a43","activeSolidBg":"#363a43","activeSubtleBg":"#d0d2d8","disabledBg":"#e7e8ea","disabledBorder":"#d7dade","disabledFg":"#656970","focusBorder":"#3b6bdf","hoverFg":"#40444c","hoverSolidBg":"#40444c","hoverSubtleBg":"#dbdde3"},"success":{"activeFg":"#006146","activeSolidBg":"#006146","activeSubtleBg":"#c8d7d0","disabledBg":"#e7e8ea","disabledBorder":"#d7dade","disabledFg":"#656970","focusBorder":"#3b6bdf","hoverFg":"#006d4e","hoverSolidBg":"#006d4e","hoverSubtleBg":"#d4e2db"},"warning":{"activeFg":"#8e3e00","activeSolidBg":"#974300","activeSubtleBg":"#e2cec3","disabledBg":"#e7e8ea","disabledBorder":"#d7dade","disabledFg":"#656970","focusBorder":"#3b6bdf","hoverFg":"#9d4600","hoverSolidBg":"#a64a00","hoverSubtleBg":"#ecd9d0"}},"tones":{"brand":{"fg":"#1d4ed8","onSolid":"#ffffff","outlineBorder":"#5d84dd","solidBg":"#1d4ed8","subtleBg":"#dfeaff","subtleBorder":"#a1c0ff"},"critical":{"fg":"#b91c1c","onSolid":"#ffffff","outlineBorder":"#c8685e","solidBg":"#b91c1c","subtleBg":"#fee2de","subtleBorder":"#fca69b"},"default":{"fg":"#13161c","onSolid":"#ffffff","outlineBorder":"#7f8289","solidBg":"#13161c","subtleBg":"#f3f4f6","subtleBorder":"#d7dade"},"info":{"fg":"#1e40af","onSolid":"#ffffff","outlineBorder":"#6686cf","solidBg":"#1e40af","subtleBg":"#e0eafe","subtleBorder":"#a2bfff"},"subdued":{"fg":"#494d55","onSolid":"#ffffff","outlineBorder":"#7f8289","solidBg":"#494d55","subtleBg":"#e7e9ee","subtleBorder":"#7f8289"},"success":{"fg":"#047857","onSolid":"#ffffff","outlineBorder":"#5f967e","solidBg":"#047857","subtleBg":"#e0ede7","subtleBorder":"#9dccb7"},"warning":{"fg":"#ac4d00","onSolid":"#ffffff","outlineBorder":"#b77653","solidBg":"#b45309","subtleBg":"#f7e5dc","subtleBorder":"#ebb192"}}}},"lightCodeSyntax":{"bg":"#191d24","comment":"#999fa9","fg":"#dadee6","keyword":"#9dbdff","number":"#fc9d91","punctuation":"#bca8e3","string":"#e7cc76","type":"#7ddeb6"},"meta":{"description":"Default chromatic brief reproducing Fuaran.UI.Defaults.theme.","name":"Fuaran Reference","version":"1.0.0"},"rampLabelHex":"#000000","scale":{"borderWidth":"1px","buttonPadX":"var(--fuaran-space-md, 12px)","buttonPadY":"var(--fuaran-space-sm, 8px)","chartNegativeHex":"#d3241b","chartNeutralHex":"#999999","chartPositiveHex":"#21a766","chartSeriesHex":["#1a86ac","#bf831c","#a51574","#21a766","#6454e5","#af153d","#21a2b2","#d3241b"],"focusRingOffset":"2px","focusRingWidth":"2px","fontDisplay":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontMono":"ui-monospace, \"SF Mono\", Menlo, Consolas, monospace","fontSans":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontScale":{"2xl":"24px","3xl":"28px","base":"14px","lg":"16px","sm":"13px","xl":"20px","xs":"12px"},"fontWeight":{"bold":700,"medium":500,"regular":400,"semibold":600},"lineHeight":{"normal":1.5,"relaxed":1.75,"tight":1.25},"radius":{"full":"9999px","lg":"8px","md":"6px","sm":"4px"},"spacing":{"lg":"16px","md":"12px","sm":"8px","xl":"24px","xs":"4px"}},"sequentialRampHex":["#e9f8ff","#a7dbfd","#6dbbf2","#3a9be1","#007bcb"],"spatial":{"appearanceRules":[{"appearance":"Solid","nodeKind":"button","tone":"Brand"},{"appearance":"Solid","nodeKind":"button","tone":"Critical"},{"appearance":"Outline","nodeKind":"button"},{"appearance":"Subtle","nodeKind":"badge"},{"appearance":"Subtle","nodeKind":"callout"},{"appearance":"Subtle","nodeKind":"toast"},{"appearance":"Outline","boxRole":"Section","nodeKind":"box"},{"appearance":"Plain","nodeKind":"link"}],"borderWeightPx":1,"borderWidth":"1px","boxSurfaceRules":[{"boxRole":"Navigation","surface":"Chrome"},{"boxRole":"Main","surface":"Canvas"},{"boxRole":"Section","surface":"Region"},{"boxRole":"Header","surface":"Region"}],"buttonSize":{"fontSize":"var(--fuaran-text-base, 14px)","padX":"var(--fuaran-space-md, 12px)","padY":"var(--fuaran-space-sm, 8px)"},"cornerRadiusPx":6,"darkSectionAuto":{"asideAutoRuleStart":"1px solid var(--fuaran-surface-control-border)","sectionAutoBg":"transparent","sectionAutoBorderColor":"var(--fuaran-surface-control-border)","sectionAutoBorderWidth":"var(--fuaran-border-width)","sectionAutoPadding":"var(--fuaran-space-lg)","sectionAutoRadius":"var(--fuaran-radius-sm)","sectionAutoRuleTop":"0px solid transparent","sectionAutoShadow":"none"},"density":"Standard","gutter":"clamp(1rem, 3vw, 2rem)","lightSectionAuto":{"asideAutoRuleStart":"1px solid var(--fuaran-surface-control-border)","sectionAutoBg":"transparent","sectionAutoBorderColor":"var(--fuaran-surface-control-border)","sectionAutoBorderWidth":"var(--fuaran-border-width)","sectionAutoPadding":"var(--fuaran-space-lg)","sectionAutoRadius":"var(--fuaran-radius-sm)","sectionAutoRuleTop":"0px solid transparent","sectionAutoShadow":"none"},"measure":"54rem","radius":{"full":"9999px","lg":"8px","md":"6px","sm":"4px"},"readingMeasureRem":54,"separation":"Borders","spacing":{"lg":"16px","md":"12px","sm":"8px","xl":"24px","xs":"4px"}},"tabIndicatorHeight":"2px","tabPaddingX":"24px","tabPaddingY":"8px","tonalDepth":0.5,"typography":{"baseSizePx":14,"controlHeight":{"lg":"2.7654rem","lgRem":2.7654,"md":"2.2939rem","mdRem":2.2939,"sm":"1.8024rem","smRem":1.8024},"displayFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","displayStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontScale":{"2xl":"24px","3xl":"28px","base":"14px","lg":"16px","sm":"13px","xl":"20px","xs":"12px"},"fontWeight":{"bold":700,"medium":500,"regular":400,"semibold":600},"lineHeight":{"normal":1.5,"relaxed":1.75,"tight":1.25},"lineHeightBias":0,"monoFamilyId":"ui-monospace, \"sf mono\", menlo, consolas, monospace","monoStack":"ui-monospace, \"SF Mono\", Menlo, Consolas, monospace","readingFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","readingStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","roles":[{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"1.6394rem","fontSizeRem":1.6394,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":700,"lineHeight":1.12,"role":"Display","trackingCss":"-0.02em","trackingEm":-0.02},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"1.4459rem","fontSizeRem":1.4459,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":700,"lineHeight":1.18,"role":"PageTitle","trackingCss":"-0.015em","trackingEm":-0.015},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"1.1593rem","fontSizeRem":1.1593,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":700,"lineHeight":1.24,"role":"Section","trackingCss":"-0.01em","trackingEm":-0.01},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"1.0791rem","fontSizeRem":1.0791,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":600,"lineHeight":1.3,"role":"Subsection","trackingCss":"0em","trackingEm":0},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"1.0032rem","fontSizeRem":1.0032,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":600,"lineHeight":1.3,"role":"MinorHeading","trackingCss":"0em","trackingEm":0},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"1.064rem","fontSizeRem":1.064,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":400,"lineHeight":1.45,"role":"Lede","trackingCss":"0em","trackingEm":0},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"0.9625rem","fontSizeRem":0.9625,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":400,"lineHeight":1.55,"role":"Body","trackingCss":"0em","trackingEm":0},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"0.8284rem","fontSizeRem":0.8284,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":500,"lineHeight":1.25,"role":"Control","trackingCss":"0em","trackingEm":0},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontFeatureSettings":"\"tnum\" 1","fontSizeCss":"0.8209rem","fontSizeRem":0.8209,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontVariantNumeric":"tabular-nums","fontWeight":500,"lineHeight":1.35,"role":"Data","trackingCss":"0em","trackingEm":0},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"0.7632rem","fontSizeRem":0.7632,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":400,"lineHeight":1.4,"role":"Caption","trackingCss":"0em","trackingEm":0},{"fontFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","fontSizeCss":"0.75rem","fontSizeRem":0.75,"fontStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","fontWeight":600,"lineHeight":1.25,"role":"Eyebrow","trackingCss":"0.06em","trackingEm":0.06},{"fontFamilyId":"ui-monospace, \"sf mono\", menlo, consolas, monospace","fontFeatureSettings":"\"tnum\" 1","fontSizeCss":"0.8061rem","fontSizeRem":0.8061,"fontStack":"ui-monospace, \"SF Mono\", Menlo, Consolas, monospace","fontVariantNumeric":"tabular-nums","fontWeight":400,"lineHeight":1.45,"role":"Code","trackingCss":"0em","trackingEm":0}],"sansFamilyId":"system-ui, -apple-system, blinkmacsystemfont, \"segoe ui\", roboto, sans-serif","sansStack":"system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif","scaleRatio":1.2,"trackingBiasEm":0}}"####;

#[test]
fn resolved_theme_types_keep_compact_representation() {
    assert_eq!(std::mem::size_of::<ConcreteSurface>(), 1);
    assert_eq!(std::mem::size_of::<ConcreteAppearance>(), 1);
    assert_eq!(std::mem::size_of::<SurfacePolarity>(), 1);
    assert_eq!(std::mem::size_of::<ThemeMode>(), 1);
    assert_eq!(std::mem::size_of::<SelectionState>(), 1);
    assert_eq!(std::mem::size_of::<ValidationState>(), 1);
    assert_eq!(std::mem::size_of::<PointerState>(), 1);
    assert_eq!(std::mem::size_of::<FocusState>(), 1);
    assert_eq!(std::mem::size_of::<AvailabilityState>(), 1);
}

#[test]
fn reference_theme_matches_colour_designer_oracle_vectors() {
    let theme = ResolvedTheme::try_decode(REFERENCE_THEME_JSON)
        .expect("FuaranReference §21.1 JSON decodes cleanly");
    assert_eq!(theme.design_language_id, "fuaran-reference");
    assert_eq!(theme.design_language_version, "1.0.0");
    assert_eq!(theme.default_appearance, ConcreteAppearance::Plain);

    let typography = theme.typography.as_ref().expect("typography decoded");
    assert!((typography.base_size_px - 14.0).abs() < 1e-9);
    assert_eq!(typography.roles.len(), 12);

    let spatial = theme.spatial.as_ref().expect("spatial decoded");
    assert!((spatial.corner_radius_px - 6.0).abs() < 1e-9);
    assert!((spatial.border_weight_px - 1.0).abs() < 1e-9);
    // The default section separation is Rules (renderer 0.32.0 / Fuaran.UI 0.121.0).
    assert_eq!(spatial.separation, "Rules");

    // 1. Light + Canvas + Button + Brand + Solid + Auto
    let s1 = theme.resolve_element_style(
        ThemeMode::Light,
        ConcreteSurface::Canvas,
        "Button",
        None,
        ToneVariant::Brand,
        Appearance::Solid,
        SurfaceRole::Auto,
    );
    assert_eq!(s1.concrete_surface, ConcreteSurface::Canvas);
    assert_eq!(s1.concrete_appearance, ConcreteAppearance::Solid);
    assert_eq!(s1.polarity, SurfacePolarity::LightSurface);
    assert_eq!(s1.fill.to_wire_string(), "#1d4ed8");
    assert_eq!(s1.ink.to_hex_string(), "#ffffff");
    assert_eq!(s1.border.to_wire_string(), "#1d4ed8");
    assert_eq!(s1.icon_ink.to_hex_string(), "#ffffff");

    // 2. Light + Canvas + Box(Navigation) maps to Region in FuaranReference
    let s2 = theme.resolve_element_style(
        ThemeMode::Light,
        ConcreteSurface::Canvas,
        "Box",
        Some(BoxRole::Navigation),
        ToneVariant::Default,
        Appearance::Auto,
        SurfaceRole::Auto,
    );
    assert_eq!(s2.concrete_surface, ConcreteSurface::Region);
    assert_eq!(s2.concrete_appearance, ConcreteAppearance::Plain);
    assert_eq!(s2.polarity, SurfacePolarity::LightSurface);
    assert_eq!(s2.fill, ResolvedPaint::Transparent);
    assert_eq!(s2.ink.to_hex_string(), "#13161c");
    assert_eq!(s2.border, ResolvedPaint::Transparent);
    assert_eq!(s2.icon_ink.to_hex_string(), "#13161c");

    // 3. Light + explicit Chrome + Button(Brand, Auto, Auto)
    let s3 = theme.resolve_element_style(
        ThemeMode::Light,
        ConcreteSurface::Chrome,
        "Button",
        None,
        ToneVariant::Brand,
        Appearance::Auto,
        SurfaceRole::Auto,
    );
    assert_eq!(s3.concrete_surface, ConcreteSurface::Chrome);
    assert_eq!(s3.concrete_appearance, ConcreteAppearance::Solid);
    assert_eq!(s3.polarity, SurfacePolarity::LightSurface);
    assert_eq!(s3.fill.to_wire_string(), "#1d4ed8");
    assert_eq!(s3.ink.to_hex_string(), "#ffffff");
    assert_eq!(s3.border.to_wire_string(), "#1d4ed8");

    // 4. Dark + Sunken + Badge + Critical + Outline + Auto
    let s4 = theme.resolve_element_style(
        ThemeMode::Dark,
        ConcreteSurface::Sunken,
        "Badge",
        None,
        ToneVariant::Critical,
        Appearance::Outline,
        SurfaceRole::Auto,
    );
    assert_eq!(s4.concrete_surface, ConcreteSurface::Sunken);
    assert_eq!(s4.concrete_appearance, ConcreteAppearance::Outline);
    assert_eq!(s4.polarity, SurfacePolarity::DarkSurface);
    assert_eq!(s4.fill, ResolvedPaint::Transparent);
    assert_eq!(s4.ink.to_hex_string(), "#ff9285");
    assert_eq!(s4.border.to_wire_string(), "#a4483f");
    assert_eq!(s4.icon_ink.to_hex_string(), "#ff9285");

    // 5. Light + Sunken + Modal lowers to Overlay
    let s5 = theme.resolve_element_style(
        ThemeMode::Light,
        ConcreteSurface::Sunken,
        "Modal",
        None,
        ToneVariant::Default,
        Appearance::Auto,
        SurfaceRole::Auto,
    );
    assert_eq!(s5.concrete_surface, ConcreteSurface::Overlay);
    assert_eq!(s5.concrete_appearance, ConcreteAppearance::Plain);
    assert_eq!(s5.polarity, SurfacePolarity::LightSurface);
    assert_eq!(s5.ink.to_hex_string(), "#13161c");
}

#[test]
fn inverted_light_chrome_propagates_surface_top_down() {
    let theme = ResolvedTheme::try_decode(INVERTED_CHROME_THEME_JSON)
        .expect("inverted light-chrome §21.1 JSON decodes cleanly");

    let wire = r#"{
      "id": "root",
      "kind": {
        "$type": "Box",
        "layout": { "$type": "Auto" },
        "role": "Main",
        "children": [
          {
            "id": "nav",
            "kind": {
              "$type": "Box",
              "layout": { "$type": "Auto" },
              "role": "Navigation",
              "children": [
                {
                  "id": "nav-cta",
                  "kind": { "$type": "Button", "label": "Go", "onClick": { "$type": "Navigate", "route": "/go" } },
                  "style": { "tone": "Brand" }
                },
                {
                  "id": "nav-alert",
                  "kind": { "$type": "Callout", "title": "Heads up", "body": "Body" },
                  "style": { "tone": "Warning" }
                }
              ]
            }
          },
          {
            "id": "content",
            "kind": {
              "$type": "Box",
              "layout": { "$type": "Auto" },
              "role": "Section",
              "children": [
                { "id": "rule", "kind": { "$type": "Divider" } }
              ]
            }
          }
        ]
      }
    }"#;
    let root = decode_node(wire).expect("tree decodes");

    // Root Main box -> Canvas (LightSurface)
    let (root_style, root_child_surface) = theme.resolve_node_style(
        ThemeMode::Light,
        ConcreteSurface::Canvas,
        &root,
        RuntimeState::IDLE,
    );
    assert_eq!(root_style.concrete_surface, ConcreteSurface::Canvas);
    assert_eq!(root_style.polarity, SurfacePolarity::LightSurface);
    assert_eq!(root_child_surface, ConcreteSurface::Canvas);

    let fuaran_rs::wire::NodeKind::Box(root_box) = &root.kind else {
        panic!("expected root box");
    };
    let nav = &root_box.children[0];
    let content = &root_box.children[1];

    // Navigation box -> Chrome (DarkSurface even in ThemeMode::Light!)
    let (nav_style, nav_child_surface) = theme.resolve_node_style(
        ThemeMode::Light,
        root_child_surface,
        nav,
        RuntimeState::IDLE,
    );
    assert_eq!(nav_style.concrete_surface, ConcreteSurface::Chrome);
    assert_eq!(nav_style.concrete_appearance, ConcreteAppearance::Plain);
    assert_eq!(nav_style.polarity, SurfacePolarity::DarkSurface);
    assert_eq!(nav_style.ink.to_hex_string(), "#eaeff7");
    assert_eq!(nav_child_surface, ConcreteSurface::Chrome);

    let fuaran_rs::wire::NodeKind::Box(nav_box) = &nav.kind else {
        panic!("expected nav box");
    };
    let (cta_style, _) = theme.resolve_node_style(
        ThemeMode::Light,
        nav_child_surface,
        &nav_box.children[0],
        RuntimeState::IDLE,
    );
    assert_eq!(cta_style.concrete_surface, ConcreteSurface::Chrome);
    assert_eq!(cta_style.concrete_appearance, ConcreteAppearance::Solid);
    assert_eq!(cta_style.polarity, SurfacePolarity::DarkSurface);
    assert_eq!(cta_style.fill.to_wire_string(), "#366cf8");
    assert_eq!(cta_style.ink.to_hex_string(), "#ffffff");
    assert_eq!(cta_style.border.to_wire_string(), "#366cf8");

    let (callout_style, _) = theme.resolve_node_style(
        ThemeMode::Light,
        nav_child_surface,
        &nav_box.children[1],
        RuntimeState::IDLE,
    );
    assert_eq!(callout_style.concrete_surface, ConcreteSurface::Chrome);
    assert_eq!(
        callout_style.concrete_appearance,
        ConcreteAppearance::Subtle
    );
    assert_eq!(callout_style.polarity, SurfacePolarity::DarkSurface);
    assert_eq!(callout_style.fill.to_wire_string(), "#38251b");
    assert_eq!(callout_style.ink.to_hex_string(), "#f78f54");
    assert_eq!(callout_style.border.to_wire_string(), "#764428");

    // Sibling Section box keeps parent surface = Canvas -> resolves to Region (LightSurface, Outline)
    let (sec_style, sec_child_surface) = theme.resolve_node_style(
        ThemeMode::Light,
        root_child_surface,
        content,
        RuntimeState::IDLE,
    );
    assert_eq!(sec_style.concrete_surface, ConcreteSurface::Region);
    assert_eq!(sec_style.concrete_appearance, ConcreteAppearance::Outline);
    assert_eq!(sec_style.polarity, SurfacePolarity::LightSurface);
    assert_eq!(sec_child_surface, ConcreteSurface::Region);

    // Child Divider inside Section inherits Region without mutating polarity
    let fuaran_rs::wire::NodeKind::Box(sec_box) = &content.kind else {
        panic!("expected section box");
    };
    let (div_style, _) = theme.resolve_node_style(
        ThemeMode::Light,
        sec_child_surface,
        &sec_box.children[0],
        RuntimeState::IDLE,
    );
    assert_eq!(div_style.concrete_surface, ConcreteSurface::Region);
    assert_eq!(div_style.polarity, SurfacePolarity::LightSurface);
}

#[test]
fn five_layer_state_cascade_respects_priority_order() {
    let theme = ResolvedTheme::try_decode(INVERTED_CHROME_THEME_JSON).expect("decodes");
    let pal = theme.surface_palette(ThemeMode::Light, ConcreteSurface::Chrome);
    let baselines = &pal.baselines;
    let brand_idle = pal.tones.get(ToneVariant::Brand);
    let brand_states = pal.states.get(ToneVariant::Brand);
    let crit_idle = pal.tones.get(ToneVariant::Critical);

    // Layer 1: Selection overrides idle fill/ink/border (Outline button selected)
    let selected = theme.resolve_state_style(
        ThemeMode::Light,
        ConcreteSurface::Chrome,
        "Button",
        None,
        ToneVariant::Default,
        Appearance::Outline,
        SurfaceRole::Auto,
        RuntimeState {
            selection: SelectionState::Selected,
            ..RuntimeState::IDLE
        },
    );
    assert_eq!(selected.fill, ResolvedPaint::Solid(baselines.selection_bg));
    assert_eq!(selected.ink, baselines.selection_ink);
    assert_eq!(selected.icon_ink, baselines.selection_ink);
    assert_eq!(
        selected.selection_indicator,
        Some(baselines.selection_indicator)
    );
    assert_eq!(
        selected.border,
        ResolvedPaint::Solid(baselines.selection_indicator)
    );

    // Layer 3 preserves Selection on Selected+Hover (never reverts to unselected hover)
    let selected_hover = theme.resolve_state_style(
        ThemeMode::Light,
        ConcreteSurface::Chrome,
        "Button",
        None,
        ToneVariant::Default,
        Appearance::Outline,
        SurfaceRole::Auto,
        RuntimeState {
            selection: SelectionState::Selected,
            pointer: PointerState::Hover,
            ..RuntimeState::IDLE
        },
    );
    assert_eq!(
        selected_hover.fill,
        ResolvedPaint::Solid(baselines.selection_bg)
    );
    assert_eq!(selected_hover.ink, baselines.selection_ink);
    assert_eq!(
        selected_hover.selection_indicator,
        Some(baselines.selection_indicator)
    );

    // Layer 3 shifts Solid + Hover/Pressed on enabled unselected valid nodes
    let solid_hover = theme.resolve_state_style(
        ThemeMode::Light,
        ConcreteSurface::Chrome,
        "Button",
        None,
        ToneVariant::Brand,
        Appearance::Solid,
        SurfaceRole::Auto,
        RuntimeState {
            pointer: PointerState::Hover,
            ..RuntimeState::IDLE
        },
    );
    assert_eq!(
        solid_hover.fill,
        ResolvedPaint::Solid(brand_states.hover_solid_bg)
    );
    assert_eq!(solid_hover.ink, brand_idle.on_solid);

    let outline_pressed = theme.resolve_state_style(
        ThemeMode::Light,
        ConcreteSurface::Chrome,
        "Button",
        None,
        ToneVariant::Brand,
        Appearance::Outline,
        SurfaceRole::Auto,
        RuntimeState {
            pointer: PointerState::Pressed,
            ..RuntimeState::IDLE
        },
    );
    assert_eq!(
        outline_pressed.fill,
        ResolvedPaint::Solid(brand_states.active_subtle_bg)
    );
    assert_eq!(outline_pressed.ink, brand_states.active_fg);
    assert_eq!(
        outline_pressed.border,
        ResolvedPaint::Solid(brand_states.active_fg)
    );

    // Layer 2: Validation invalid sets critical border + subtle critical fill/ink for unselected
    let invalid = theme.resolve_state_style(
        ThemeMode::Light,
        ConcreteSurface::Chrome,
        "FormField",
        None,
        ToneVariant::Default,
        Appearance::Outline,
        SurfaceRole::Auto,
        RuntimeState {
            validation: ValidationState::Invalid,
            pointer: PointerState::Hover,
            focus: FocusState::FocusVisible,
            ..RuntimeState::IDLE
        },
    );
    assert_eq!(
        invalid.border,
        ResolvedPaint::Solid(crit_idle.outline_border)
    );
    assert_eq!(invalid.fill, ResolvedPaint::Solid(crit_idle.subtle_bg));
    assert_eq!(invalid.ink, crit_idle.fg);
    assert_eq!(invalid.focus_ring, Some(baselines.focus_ring_color));

    // Layer 4 + 5: Disabled strips focus_ring while preserving Selected indicator & fill
    let selected_disabled = theme.resolve_state_style(
        ThemeMode::Light,
        ConcreteSurface::Chrome,
        "Button",
        None,
        ToneVariant::Brand,
        Appearance::Outline,
        SurfaceRole::Auto,
        RuntimeState {
            selection: SelectionState::Selected,
            focus: FocusState::FocusVisible,
            availability: AvailabilityState::Disabled,
            ..RuntimeState::IDLE
        },
    );
    assert_eq!(selected_disabled.focus_ring, None);
    assert_eq!(
        selected_disabled.fill,
        ResolvedPaint::Solid(baselines.selection_bg)
    );
    assert_eq!(selected_disabled.ink, baselines.selection_ink);
    assert_eq!(
        selected_disabled.selection_indicator,
        Some(baselines.selection_indicator)
    );

    // Unselected Disabled dims via disabled_fg / disabled_bg / disabled_border and clears focus ring
    let disabled = theme.resolve_state_style(
        ThemeMode::Light,
        ConcreteSurface::Chrome,
        "Button",
        None,
        ToneVariant::Brand,
        Appearance::Solid,
        SurfaceRole::Auto,
        RuntimeState {
            pointer: PointerState::Hover,
            focus: FocusState::FocusVisible,
            availability: AvailabilityState::Disabled,
            ..RuntimeState::IDLE
        },
    );
    assert_eq!(disabled.focus_ring, None);
    assert_eq!(
        disabled.fill,
        ResolvedPaint::Solid(brand_states.disabled_bg)
    );
    assert_eq!(disabled.ink, brand_states.disabled_fg);
    assert_eq!(
        disabled.border,
        ResolvedPaint::Solid(brand_states.disabled_border)
    );
}

#[test]
fn component_style_override_applies_and_falls_back_icon_ink_to_ink() {
    let patched = REFERENCE_THEME_JSON.replacen(
        r#""componentOverrides":[]"#,
        r##""componentOverrides":[{"appearance":"Outline","borderHex":"#123456","fillHex":"#abcdef","inkHex":"#112233","mode":"Light","nodeKind":"metric","surface":"Chrome","tone":"Brand"}]"##,
        1,
    );
    let theme = ResolvedTheme::try_decode(&patched).expect("patched theme decodes");
    let st = theme.resolve_element_style(
        ThemeMode::Light,
        ConcreteSurface::Chrome,
        "Metric",
        None,
        ToneVariant::Brand,
        Appearance::Outline,
        SurfaceRole::Auto,
    );
    assert_eq!(st.fill, ResolvedPaint::Solid(Rgba8::rgb(0xab, 0xcd, 0xef)));
    assert_eq!(
        st.border,
        ResolvedPaint::Solid(Rgba8::rgb(0x12, 0x34, 0x56))
    );
    assert_eq!(st.ink, Rgba8::rgb(0x11, 0x22, 0x33));
    assert_eq!(st.icon_ink, Rgba8::rgb(0x11, 0x22, 0x33));
}

#[test]
fn resolved_theme_enforces_section_21_1_limits_and_malformed_rejections() {
    let over = " ".repeat(MAX_DOCUMENT_BYTES + 1);
    let err = ResolvedTheme::try_decode(&over).expect_err("oversized document rejected");
    assert_eq!(err.code, DecodeErrorCode::LimitExceeded);
    assert_eq!(err.path, "$");

    let deep = format!(
        "{}{}{}",
        "[".repeat(MAX_JSON_DEPTH + 1),
        "0",
        "]".repeat(MAX_JSON_DEPTH + 1)
    );
    let err = ResolvedTheme::try_decode(&deep).expect_err("over-deep JSON rejected");
    assert_eq!(err.code, DecodeErrorCode::LimitExceeded);

    let long_id = "x".repeat(MAX_STRING_LENGTH + 1);
    let huge_str = format!(r#"{{"designLanguageId":"{long_id}"}}"#);
    let err = ResolvedTheme::try_decode(&huge_str).expect_err("overlong string rejected");
    assert_eq!(err.code, DecodeErrorCode::LimitExceeded);

    let big_arr = format!(
        r#"{{"arr":[{}]}}"#,
        vec!["0"; MAX_ARRAY_LENGTH + 1].join(",")
    );
    let err = ResolvedTheme::try_decode(&big_arr).expect_err("overlong array rejected");
    assert_eq!(err.code, DecodeErrorCode::LimitExceeded);

    let wrong_type = REFERENCE_THEME_JSON.replacen(
        r#""$type":"ResolvedTheme""#,
        r#""$type":"ThemeManifest""#,
        1,
    );
    let err = ResolvedTheme::try_decode(&wrong_type).expect_err("wrong $type rejected");
    assert_eq!(err.code, DecodeErrorCode::WrongType);

    let bad_hex = REFERENCE_THEME_JSON.replacen("#1d4ed8", "not-a-hex", 1);
    let err = ResolvedTheme::try_decode(&bad_hex).expect_err("invalid hex rejected");
    assert_eq!(err.code, DecodeErrorCode::WrongType);

    assert_eq!(
        ResolvedTheme::try_decode(r#"{"a":1,"a":2}"#)
            .expect_err("duplicate key")
            .code,
        DecodeErrorCode::InvalidJson
    );
}
