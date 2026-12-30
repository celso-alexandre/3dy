pub const STORES: [(&str, &str, [u8; 3]); 4] = [
    ("MakerWorld", "https://makerworld.com/pt", [63, 157, 87]),
    ("Printables", "https://www.printables.com/", [226, 112, 58]),
    ("Thangs", "https://thangs.com/", [79, 143, 214]),
    ("Creality Cloud", "https://www.crealitycloud.com/", [138, 123, 224]),
];

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Front {
    #[default]
    File,
    New,
    Web,
}
