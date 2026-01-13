//! Test to verify Parley's font_index behavior with TTC font collections.
//!
//! Run with: cargo run --example font_index_test

use parley::{FontStack, FontWeight, StyleProperty, LayoutContext, FontContext};
use std::borrow::Cow;

// Use [u8; 4] as brush - it implements parley::Brush via blanket impl
type Brush = [u8; 4];

fn test_font(font_family: &str, bold_first: bool) {
    let mut fcx = FontContext::new();
    let mut lcx = LayoutContext::<Brush>::new();

    let font_stack = FontStack::Source(Cow::Owned(font_family.to_string()));

    let mut base_style = parley::TextStyle::default();
    base_style.font_stack = font_stack;
    base_style.font_size = 17.0;

    let scale = 1.0;
    let mut builder = lcx.tree_builder(&mut fcx, scale, true, &base_style);

    if bold_first {
        // Push BOLD text first
        builder.push_style_modification_span(&[StyleProperty::FontWeight(FontWeight::BOLD)]);
        builder.push_text("Bold");
        builder.pop_style_span();

        // Push NORMAL text
        builder.push_style_modification_span(&[StyleProperty::FontWeight(FontWeight::NORMAL)]);
        builder.push_text(" normal");
        builder.pop_style_span();
    } else {
        // Push NORMAL text first
        builder.push_style_modification_span(&[StyleProperty::FontWeight(FontWeight::NORMAL)]);
        builder.push_text("Normal");
        builder.pop_style_span();

        // Push BOLD text
        builder.push_style_modification_span(&[StyleProperty::FontWeight(FontWeight::BOLD)]);
        builder.push_text(" bold");
        builder.pop_style_span();
    }

    let (mut layout, text) = builder.build();
    layout.break_all_lines(Some(800.0));

    let order = if bold_first { "Bold first" } else { "Normal first" };
    println!("\n=== {} with '{}' ===", order, font_family);
    println!("Text: '{}'", text);

    let mut font_indices = Vec::new();
    let mut font_data_lens = Vec::new();
    let mut normalized_coords_vec: Vec<Vec<i16>> = Vec::new();

    for (line_idx, line) in layout.lines().enumerate() {
        println!("Line {}:", line_idx);
        for (run_idx, run) in line.runs().enumerate() {
            let font = run.font();
            let text_range = run.text_range();
            let normalized_coords: Vec<i16> = run.normalized_coords().to_vec();
            println!(
                "  Run {}: text_range={:?}, font_index={}, font_data_len={}, normalized_coords={:?}",
                run_idx,
                text_range,
                font.index,
                font.data.len(),
                normalized_coords,
            );
            font_indices.push(font.index);
            font_data_lens.push(font.data.len());
            normalized_coords_vec.push(normalized_coords);
        }
    }

    println!("\nAnalysis:");
    if font_indices.len() >= 2 {
        let idx1 = font_indices[0];
        let idx2 = font_indices[1];
        let len1 = font_data_lens[0];
        let len2 = font_data_lens[1];
        let coords1 = &normalized_coords_vec[0];
        let coords2 = &normalized_coords_vec[1];

        if len1 != len2 {
            println!("  ✓ WORKING (static): Different font files (data_len: {} vs {})", len1, len2);
        } else if idx1 != idx2 {
            println!("  ✓ WORKING (TTC): Different font indices ({} vs {}) within same file", idx1, idx2);
        } else if !coords1.is_empty() || !coords2.is_empty() {
            // Same font file and index, but has normalized_coords - variable font
            if coords1 != coords2 {
                println!("  ✓ WORKING (variable): Different normalized_coords");
                println!("    Bold coords: {:?}", coords1);
                println!("    Normal coords: {:?}", coords2);
            } else if coords1.is_empty() && coords2.is_empty() {
                println!("  ⚠️  BUG (variable): Both runs have empty normalized_coords");
            } else {
                println!("  ⚠️  PARTIAL: Same normalized_coords for different weights");
                println!("    Both have: {:?}", coords1);
            }
        } else {
            println!("  ⚠️  BUG: Both runs use same font (index={}, data_len={}), no variation", idx1, len1);
        }
    } else {
        println!("  ❌ MERGED: Only {} run(s) created - styles were merged into one", font_indices.len());
    }
}

fn main() {
    println!("=======================================================");
    println!("Font Index Test - Verifying Parley TTC Font Resolution");
    println!("=======================================================");
    println!("\nReference file sizes:");
    println!("  Helvetica.ttc:     2,369,592 bytes");
    println!("  HelveticaNeue.ttc: 4,472,716 bytes");
    println!("  SFNS.ttf:          8,333,964 bytes (actual San Francisco font)");
    println!("\nNote: The macOS system font is '.SF NS' (with dot prefix),");
    println!("      not 'SF Pro' which is just Apple's marketing name.");

    // TTC Font Collections (expected to fail)
    println!("\n--- TTC FONT COLLECTIONS ---");

    // SF Pro - known TTC on macOS
    test_font("SF Pro", true);
    test_font("SF Pro", false);

    // Try different SF family names
    test_font("SF NS", true);
    test_font(".SF NS", true);
    test_font("San Francisco", true);
    test_font(".AppleSystemUIFont", true);

    // Helvetica - the classic TTC (2,369,592 bytes)
    test_font("Helvetica", true);

    // Helvetica Neue - another macOS TTC
    test_font("Helvetica Neue", true);

    // SF Mono - another SF family TTC
    test_font("SF Mono", true);

    // Hiragino Sans - Japanese font, usually TTC on macOS
    test_font("Hiragino Sans", true);

    // Static Font Files (expected to work)
    println!("\n--- STATIC FONT FILES ---");

    // EB Garamond - separate files for each weight
    test_font("EB Garamond", true);

    // Times New Roman - classic static font
    test_font("Times New Roman", true);

    // Georgia - another static font
    test_font("Georgia", true);

    // Variable Fonts (behavior unknown - let's find out)
    println!("\n--- VARIABLE FONTS ---");

    // Inter - popular variable font (if installed)
    test_font("Inter", true);

    // Recursive - variable font (if installed)
    test_font("Recursive", true);

    // Source Code Pro - may have variable version
    test_font("Source Code Pro", true);

    // JetBrains Mono - has variable version
    test_font("JetBrains Mono", true);

    println!("\n=======================================================");
    println!("Summary:");
    println!("- TTC collections: Expect BUG (runs merged, first weight wins)");
    println!("- Static fonts: Expect WORKING (separate files per weight)");
    println!("- Variable fonts: Unknown - should use normalized_coords");
    println!("=======================================================");
}
