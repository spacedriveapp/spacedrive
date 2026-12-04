//! Generate TypeScript types using Specta and our rspc-inspired type extraction system
//!
//! This binary automatically discovers all registered operations and queries
//! and generates comprehensive TypeScript types for the complete Spacedrive API.
//!
//! This is the TypeScript equivalent of generate_swift_types.rs
//!
//! With no arguments the file lands in `packages/ts-client/src/generated/`.
//! `--out <dir>` writes `types.ts` into `<dir>` instead, so CI can publish the
//! types without touching the tree.

use std::path::{Path, PathBuf};

// Import our type extraction system (same as Swift)
use sd_core::infra::wire::type_extraction::{
	create_spacedrive_api_structure, generate_spacedrive_api, ApiOperationType, ApiQueryType,
	SpacedriveApiStructure,
};
use specta_typescript::Typescript;

/// Trait for types that can generate TypeScript union members
trait TypeScriptUnionMember {
	fn identifier(&self) -> &str;
	fn input_type_name(&self) -> &str;
	fn output_type_name(&self) -> &str;
}

impl TypeScriptUnionMember for ApiOperationType {
	fn identifier(&self) -> &str {
		&self.identifier
	}
	fn input_type_name(&self) -> &str {
		&self.input_type_name
	}
	fn output_type_name(&self) -> &str {
		&self.output_type_name
	}
}

impl TypeScriptUnionMember for ApiQueryType {
	fn identifier(&self) -> &str {
		&self.identifier
	}
	fn input_type_name(&self) -> &str {
		&self.input_type_name
	}
	fn output_type_name(&self) -> &str {
		&self.output_type_name
	}
}

/// Trait for types that can generate wire method mappings
trait WireMethodMember {
	fn identifier(&self) -> &str;
	fn wire_method(&self) -> &str;
}

impl WireMethodMember for ApiOperationType {
	fn identifier(&self) -> &str {
		&self.identifier
	}
	fn wire_method(&self) -> &str {
		&self.wire_method
	}
}

impl WireMethodMember for ApiQueryType {
	fn identifier(&self) -> &str {
		&self.identifier
	}
	fn wire_method(&self) -> &str {
		&self.wire_method
	}
}

/// Generate a TypeScript type union from a list of items
fn generate_type_union<T: TypeScriptUnionMember + Clone>(
	code: &mut String,
	type_name: &str,
	items: &[T],
) {
	// A union with no members is still a type a hook can name; it admits
	// nothing until a member registers.
	if items.is_empty() {
		code.push_str(&format!("export type {} = never;\n\n", type_name));
		return;
	}

	code.push_str(&format!("export type {} =\n", type_name));
	let mut sorted_items: Vec<T> = items.to_vec();
	sorted_items.sort_by(|a, b| a.identifier().cmp(b.identifier()));

	for (i, item) in sorted_items.iter().enumerate() {
		let separator = if i == 0 { "  " } else { "| " };
		code.push_str(&format!(
			"  {} {{ type: '{}'; input: {}; output: {} }}\n",
			separator,
			item.identifier(),
			item.input_type_name(),
			item.output_type_name()
		));
	}
	code.push_str(";\n\n");
}

/// Generate wire method mappings for a section
fn generate_wire_methods<T: WireMethodMember + Clone>(
	code: &mut String,
	section_name: &str,
	items: &[T],
) {
	if items.is_empty() {
		code.push_str(&format!("  {}: {{}},\n\n", section_name));
		return;
	}

	code.push_str(&format!("  {}: {{\n", section_name));
	let mut sorted_items: Vec<T> = items.to_vec();
	sorted_items.sort_by(|a, b| a.identifier().cmp(b.identifier()));

	for item in &sorted_items {
		code.push_str(&format!(
			"    '{}': '{}',\n",
			item.identifier(),
			item.wire_method()
		));
	}
	code.push_str("  },\n\n");
}

/// Print summary statistics for API structure
fn print_summary(api_structure: &SpacedriveApiStructure) {
	println!("\nSummary:");
	println!(
		"   • Core Actions: {} operations",
		api_structure.core_actions.len()
	);
	println!(
		"   • Library Actions: {} operations",
		api_structure.library_actions.len()
	);
	println!(
		"   • Core Queries: {} queries",
		api_structure.core_queries.len()
	);
	println!(
		"   • Library Queries: {} queries",
		api_structure.library_queries.len()
	);
}

/// Reads `--out <dir>` or `--out=<dir>` from the command line.
///
/// Anything else is rejected so a typo cannot silently fall back to rewriting
/// the committed file.
fn parse_out_dir() -> Result<Option<PathBuf>, String> {
	let mut args = std::env::args().skip(1);
	let mut out = None;
	while let Some(arg) = args.next() {
		if arg == "--out" {
			let dir = args.next().ok_or("--out needs a directory")?;
			if dir.is_empty() || dir.starts_with('-') {
				return Err(format!("--out needs a directory, got: {dir:?}"));
			}
			out = Some(PathBuf::from(dir));
		} else if let Some(dir) = arg.strip_prefix("--out=") {
			if dir.is_empty() {
				return Err("--out= needs a directory".to_string());
			}
			out = Some(PathBuf::from(dir));
		} else {
			return Err(format!(
				"unknown argument: {arg}\nusage: generate_typescript_types [--out <dir>]"
			));
		}
	}
	Ok(out)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
	let out_dir = parse_out_dir()?;

	println!("️Generating TypeScript types using Specta + rspc-inspired type extraction...");

	// Use our automatic type extraction system to discover all operations and queries
	// This is the SAME system used for Swift generation!
	let (operations, queries, preflights, types) = generate_spacedrive_api();

	println!(
		"Discovered {} operations and {} queries",
		operations.len(),
		queries.len()
	);

	// Create the API structure
	let api_structure = create_spacedrive_api_structure(&operations, &queries, &preflights);

	println!("API Structure Summary:");
	println!("  • Core Actions: {}", api_structure.core_actions.len());
	println!(
		"  • Library Actions: {}",
		api_structure.library_actions.len()
	);
	println!("  • Core Queries: {}", api_structure.core_queries.len());
	println!(
		"  • Library Queries: {}",
		api_structure.library_queries.len()
	);

	// Generate TypeScript types from the discovered types
	// Default: the shared ts-client package at repo root (parent of core/).
	let output_path = match out_dir {
		Some(dir) => dir.join("types.ts"),
		None => Path::new(env!("CARGO_MANIFEST_DIR"))
			.parent()
			.expect("core should have parent directory")
			.join("packages/ts-client/src/generated/types.ts"),
	};
	if let Some(parent) = output_path.parent() {
		std::fs::create_dir_all(parent)?;
	}

	let mut typescript_code = String::new();

	// Header
	typescript_code.push_str(
		"// Generated by Spacedrive using Specta + rspc-inspired type extraction - DO NOT EDIT\n",
	);
	typescript_code.push_str(
		"// This file is auto-generated. See core/src/bin/generate_typescript_types.rs\n\n",
	);

	// Add Empty type for unit type (())
	typescript_code.push_str("// Empty type for operations with no input\n");
	typescript_code.push_str("export type Empty = Record<string, never>;\n\n");

	// Generate all types using Specta TypeScript
	// Note: TypeScript Specta doesn't have built-in duplicate handling like Swift
	// The error about duplicate types is expected - multiple operations reference the same types
	let typescript = Typescript::default()
		.header("")
		.bigint(specta_typescript::BigIntExportBehavior::Number);

	// Export types - duplicates will cause an error but that's OK for now
	// The TypeCollection naturally deduplicates based on type ID, but Specta checks
	// for duplicate names. In our case, we have two types named "LibraryStatistics"
	// from different modules, which is a Rust codebase issue to fix later.
	// A failed export must abort before the file is written: continuing with
	// an empty type section produces a types.ts stripped of every definition,
	// which breaks the frontend far more subtly than a loud failure here.
	let individual_types = match typescript.export(&types) {
		Ok(code) => code,
		Err(e) => {
			eprintln!("ERROR: type export failed: {}", e);
			eprintln!("Most likely two Rust types share a name; rename one and rerun.");
			eprintln!("The existing types.ts was left untouched.");
			std::process::exit(1);
		}
	};

	println!(
		"Generated {} characters of TypeScript code",
		individual_types.len()
	);

	typescript_code.push_str(&individual_types);
	typescript_code.push('\n');

	// Generate operation/query type unions (like Swift enums)
	typescript_code.push_str("// ===== API Type Unions =====\n\n");

	generate_type_union(
		&mut typescript_code,
		"CoreAction",
		&api_structure.core_actions,
	);
	generate_type_union(
		&mut typescript_code,
		"LibraryAction",
		&api_structure.library_actions,
	);
	generate_type_union(
		&mut typescript_code,
		"CoreQuery",
		&api_structure.core_queries,
	);
	generate_type_union(
		&mut typescript_code,
		"LibraryQuery",
		&api_structure.library_queries,
	);
	generate_type_union(
		&mut typescript_code,
		"LibraryValidate",
		&api_structure.library_validates,
	);
	generate_type_union(
		&mut typescript_code,
		"LibraryPreview",
		&api_structure.library_previews,
	);

	// Wire method mapping (for client implementation)
	typescript_code.push_str("// ===== Wire Method Mappings =====\n\n");
	typescript_code.push_str("export const WIRE_METHODS = {\n");

	generate_wire_methods(
		&mut typescript_code,
		"coreActions",
		&api_structure.core_actions,
	);
	generate_wire_methods(
		&mut typescript_code,
		"libraryActions",
		&api_structure.library_actions,
	);
	generate_wire_methods(
		&mut typescript_code,
		"coreQueries",
		&api_structure.core_queries,
	);
	generate_wire_methods(
		&mut typescript_code,
		"libraryQueries",
		&api_structure.library_queries,
	);
	generate_wire_methods(
		&mut typescript_code,
		"libraryValidates",
		&api_structure.library_validates,
	);
	generate_wire_methods(
		&mut typescript_code,
		"libraryPreviews",
		&api_structure.library_previews,
	);

	typescript_code.push_str("} as const;\n");

	// Always write the file, even if type generation had issues
	// The wire method mappings and type unions are still valuable!
	std::fs::write(&output_path, &typescript_code)?;

	println!("\nGenerated TypeScript types to: {}", output_path.display());
	println!("Specta TypeScript generation completed!");
	println!(
		"All {} operations and {} queries automatically discovered and exported!",
		operations.len(),
		queries.len()
	);

	// Generate a summary of what was created
	print_summary(&api_structure);
	println!("\nNext steps:");
	println!("   1. Check {}", output_path.display());
	println!("   2. Import types in your client code");
	println!("   3. Use WIRE_METHODS for JSON-RPC calls");

	Ok(())
}
