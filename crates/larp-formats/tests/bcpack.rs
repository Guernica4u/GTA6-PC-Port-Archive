use larp_formats::bcpack::{Tables, decode};

fn bytes(hex: &str) -> Vec<u8> {
    assert!(hex.len().is_multiple_of(2));
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn fixed_dictionary_matches_synthetic_bc_blocks() {
    let tables = Tables::builtin().unwrap();
    for line in include_str!("fixtures/bcpack.txt").lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let [format, name, packed, expected] =
            line.split_ascii_whitespace().collect::<Vec<_>>()[..]
        else {
            panic!("invalid fixture: {line}");
        };
        let format = format.parse::<u8>().unwrap();
        let packed = bytes(packed);
        let expected = bytes(expected);
        let mut output = vec![0; expected.len()];
        decode(format, &packed, &mut output, &tables).unwrap_or_else(|err| panic!("{name}: {err}"));
        assert!(output == expected, "{name}: output differs");

        let mut padded = packed.clone();
        padded.extend_from_slice(&[0; 8]);
        decode(format, &padded, &mut output, &tables).unwrap_or_else(|err| panic!("{name}: {err}"));
        assert!(output == expected, "{name}: padding changed output");

        padded.push(0xff);
        for malformed in [&padded[..], &packed[..packed.len() / 2]] {
            output.fill(0xa5);
            assert!(
                decode(format, malformed, &mut output, &tables).is_err(),
                "{name}: invalid stream accepted"
            );
            assert!(
                output.iter().all(|&byte| byte == 0xa5),
                "{name}: invalid stream touched destination"
            );
        }
    }
}
