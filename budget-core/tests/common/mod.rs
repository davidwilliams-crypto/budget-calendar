//! Generate the December 2021 regression example without loading a budget from disk.
//! Build the wire text independently of the serializer so roundtrip tests check both directions.
pub fn sample_text() -> String {
    let mut text = String::from("v,2\n:, 20120116:500.0\n=,\n");
    for (amount, name, date, every, flags, image, options) in [
        ("-1100.0", "Rent", 20120101, "1m", 16, "", ""),
        ("1500.0", "Salary", 20040730, "2w", 16, "", ""),
        ("-500.0", "Savings", 20120105, "1m", 16, "", ""),
        ("-100.0", "Groceries", 20120107, "1w", 16, "", ""),
        ("-250.0", "Visa Pmt", 20120118, "1m", 17, "", ""),
        ("-50.0", "TV", 20120113, "1m", 16, "", ""),
        ("-400.0", "Car Loan", 20120114, "1m", 16, "", ", $Auto"),
        ("-30.0", "Gasoline", 20120108, "1w", 16, "", ", $Auto"),
        ("-80.0", "Car Insurance", 20120116, "1m", 16, "", ", $Auto"),
        (
            "-100.0#",
            "Hydro",
            20120119,
            "1m",
            16,
            "power1.png",
            ", $Utilities, 99990101&ffff00",
        ),
        ("-30.0", "Mobile", 20120121, "1m", 16, "", ", $Utilities"),
    ] {
        text.push_str(&format!(
            "{amount}, {name}, {date}, {every}, 0, {date}, {flags}, {image} {options}\n"
        ));
    }
    text
}
