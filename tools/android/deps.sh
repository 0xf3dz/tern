# Sourced by the APK build and Android Java tests, with a private $work directory.
deps=target/android/deps
mkdir -p "$deps"
fetch() {
	local url=$1 name=$2 expected=$3 file actual
	file=$deps/$name
	if [[ ! -f $file ]]; then
		file=$work/$name
		curl -fsSL --retry 3 -o "$file" "$url"
	fi
	actual=$(shasum -a 256 "$file")
	if [[ ${actual%% *} != "$expected" ]]; then
		echo "$file has SHA-256 ${actual%% *}, not $expected" >&2
		exit 1
	fi
	if [[ $file == "$work/$name" ]]; then
		mv "$file" "$deps/$name"
	fi
}

# WebViewCompat.setProfile isolates embedded pages from browser sign-ins.
google=https://dl.google.com/dl/android/maven2
webkit=webkit-1.18.0.aar
fetch "$google/androidx/webkit/webkit/1.18.0/$webkit" "$webkit" \
	f15a0bd7d51f4bb8dffdd3a2cf5829f9a7de9ad4ba2682fa85d619032050581f
unzip -p "$deps/$webkit" classes.jar >"$work/webkit.jar"
