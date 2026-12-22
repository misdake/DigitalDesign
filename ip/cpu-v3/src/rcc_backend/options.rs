use rcc::{Opts, RccConfig};

/// Instruction padding before a measured function boundary in a code bank.
#[derive(Clone, Debug)]
pub struct CodePadding {
    pub segment: u16,
    pub before: u16,
    pub source: &'static str,
    pub words: u16,
}

/// Anchor a cache layout to a unique source function in one code segment.
#[derive(Clone, Debug)]
pub struct FunctionPadding {
    pub segment: u16,
    pub source: &'static str,
    pub function: &'static str,
    pub words: u16,
}

/// Keep a small position-independent leaf in the listed caller code banks.
#[derive(Clone, Debug)]
pub struct CodeReplica {
    pub source: &'static str,
    pub function: &'static str,
    pub caller_segments: &'static [u16],
}

/// CpuV3 target and ABI options.
#[derive(Clone, Debug)]
pub struct CompilerOptions {
    pub asset_banks: Vec<rcc::frontend::static_assets::AssetBank>,
    pub asset_dependencies: Vec<(String, String)>,
    pub pack_storage: bool,
    pub gpu_debug: bool,
    /// Preserve F44..F62 across all calls in one consistently built RCC image.
    pub preserve_fpu_across_calls: bool,
    /// Reuse spare caller-saved registers across direct calls in a closed image.
    pub use_direct_call_clobbers: bool,
    pub opt: Opts,
    /// Automatic/explicit pre-ABI inlining policy and bounded compilation costs.
    pub inline: rcc::InlineOptions,
    pub stack_init: u16,
    pub data_base: u16,
    pub code_base: u16,
    /// Code and ordinary data use different physical segments. This permits
    /// their 16-bit offset ranges to overlap.
    pub separate_code_data_segments: bool,
    /// Apply this measured layout only when every unpadded boundary matches.
    pub code_padding: Vec<CodePadding>,
    /// Resolved before padding, with the same control-flow and capacity checks.
    pub function_padding: Vec<FunctionPadding>,
    pub function_order: super::FunctionOrder,
    pub code_replicas: Vec<CodeReplica>,
    pub heap_begin: u16,
    pub heap_size: u16,
    pub vec_init_cap: u16,
}

impl Default for CompilerOptions {
    fn default() -> Self {
        Self {
            asset_banks: Vec::new(),
            asset_dependencies: Vec::new(),
            pack_storage: false,
            gpu_debug: false,
            preserve_fpu_across_calls: false,
            use_direct_call_clobbers: false,
            opt: Opts::default(),
            inline: rcc::InlineOptions::default(),
            stack_init: crate::DEFAULT_STACK_TOP,
            data_base: crate::DEFAULT_DATA_BASE,
            code_base: 0,
            separate_code_data_segments: false,
            code_padding: Vec::new(),
            function_padding: Vec::new(),
            function_order: super::FunctionOrder::Default,
            code_replicas: Vec::new(),
            heap_begin: 0x8000,
            heap_size: 0x6000,
            vec_init_cap: 4,
        }
    }
}

impl CompilerOptions {
    /// Layout for an application entered with distinct CSEG and DSEG values.
    ///
    /// The first three 32-KiB data pages form one 96-KiB logical arena: 16 KiB
    /// is reserved for statics, almost 64 KiB for the current boundary-tag
    /// heap, and about 16 KiB for a stack growing down from `0xc000`.
    pub fn for_separate_code_and_data_segments(code_base: u16) -> Self {
        Self {
            stack_init: 0xc000,
            data_base: 0,
            code_base,
            separate_code_data_segments: true,
            heap_begin: 0x2000,
            heap_size: 0x7fff,
            ..Self::default()
        }
    }
}

impl RccConfig for CompilerOptions {
    fn asset_dependencies(&self) -> &[(String, String)] {
        &self.asset_dependencies
    }
    fn asset_banks(&self) -> &[rcc::frontend::static_assets::AssetBank] {
        &self.asset_banks
    }
    fn pack_storage(&self) -> bool {
        self.pack_storage
    }
    fn gpu_debug(&self) -> bool {
        self.gpu_debug
    }
    fn optimizations(&self) -> &Opts {
        &self.opt
    }
    fn data_base(&self) -> u16 {
        self.data_base
    }
    fn heap_begin(&self) -> u16 {
        self.heap_begin
    }
    fn heap_size(&self) -> u16 {
        self.heap_size
    }
    fn vec_init_cap(&self) -> u16 {
        self.vec_init_cap
    }
}
