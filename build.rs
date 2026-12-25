fn main() {
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set("ProductName", "icli");
        res.set("FileDescription", "icli - Multi-purpose personal CLI toolkit");
        res.set("OriginalFilename", "icli.exe");
        res.compile().expect("failed to compile Windows PE resources");
    }
}
